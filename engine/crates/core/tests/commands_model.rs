// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Commands for settings, output patches, network patches and cue lists, and undo coalescing
//! (ED-07). The randomised version is in `commands_prop.rs`.

mod common;

use common::*;
use openlab_core::protocol::{Delete, Upsert};
use openlab_core::*;

fn setting(setting: WorkspaceSetting) -> Command {
    Command::SetWorkspaceSetting { setting }
}

fn patch_prop(id: u128, property: PatchProperty) -> Command {
    Command::SetPatchProperty {
        id: patch_id(id),
        property,
    }
}

fn net(n: u128) -> NetworkPatch {
    NetworkPatch {
        id: net_id(n),
        name: format!("Net {n}"),
        host: "10.0.0.1".into(),
        port: 8000,
        protocol: NetworkProtocol::Tcp,
        interface: None,
        message: Default::default(),
    }
}

fn network_cue(n: u128, destination: u128) -> Cue {
    let mut c = cue(n, CueKind::Memo);
    c.kind = CueKind::Network {
        destination: net_id(destination),
        address: "/go".into(),
        args: vec![],
        send: Default::default(),
    };
    c
}

fn audio_on(n: u128, patch: u128) -> Cue {
    let mut c = cue(n, audio());
    if let CueKind::Audio { patch: p, .. } = &mut c.kind {
        *p = patch_id(patch);
    }
    c
}

/// The workspace saves and loads back unchanged, with no value problem.
fn assert_clean(ws: &Workspace) {
    let issues: Vec<_> = validate(ws)
        .into_iter()
        .filter(|i| i.severity == Severity::Error)
        .collect();
    assert!(issues.is_empty(), "{issues:?}");
    let mut repaired = ws.clone();
    let values: Vec<_> = repair(&mut repaired)
        .into_iter()
        .filter(|i| {
            !matches!(
                i.kind,
                IssueKind::PatchMissing { .. }
                    | IssueKind::NetworkPatchMissing { .. }
                    | IssueKind::UnpatchedOutputs { .. }
            )
        })
        .collect();
    assert!(values.is_empty(), "{values:?}");
    assert_eq!(&repaired, ws);
}

/// Runs `command`, then undo and redo, checking exact restoration. Returns the changed workspace.
fn round_trip(ws: &Workspace, command: Command) -> Workspace {
    let mut work = ws.clone();
    let mut history = History::new();
    assert!(history.execute(&mut work, command).unwrap());
    let after = work.clone();
    assert_ne!(&after, ws);
    assert_clean(&after);
    assert!(history.undo(&mut work).unwrap());
    assert_eq!(&work, ws, "undo restores exactly");
    assert!(history.redo(&mut work).unwrap());
    assert_eq!(work, after, "redo restores exactly");
    after
}

/// Refused: an error, and the workspace and the history are as they were.
fn refused(ws: &Workspace, command: Command) -> CommandError {
    let mut work = ws.clone();
    let mut history = History::new();
    let error = history.execute(&mut work, command).unwrap_err();
    assert_eq!(&work, ws);
    assert!(!history.can_undo());
    error
}

// ---- Audition outputs (PB-09) ----

fn audition(row: AuditionRow) -> Command {
    setting(WorkspaceSetting::Audition { row })
}

fn audition_ws() -> Workspace {
    let mut ws = workspace(vec![]);
    ws.patches.push(patch(2, 2));
    ws.network_patches.push(net(2));
    ws.midi_patches.push(MidiPatch {
        id: MidiPatchId(uuid::Uuid::from_u128(0xD5)),
        name: "Desk".into(),
        device: None,
    });
    ws.stages.push(stage_n(1));
    ws
}

#[test]
fn each_audition_output_can_be_set_and_undone_and_must_name_what_the_show_has() {
    let ws = audition_ws();
    let (desk, gone) = (ws.midi_patches[0].id, uuid::Uuid::from_u128(0xDEAD));
    let patch = AuditionOutput::Patch(patch_id(2));
    let after = round_trip(&ws, audition(AuditionRow::Audio { value: patch }));
    assert_eq!(after.settings.audition.audio, patch);
    assert_eq!(after.settings.audition.timecode, AuditionOutput::None);
    for row in [
        AuditionRow::Timecode { value: patch },
        AuditionRow::Midi {
            value: AuditionOutput::Patch(desk),
        },
        AuditionRow::Network {
            value: AuditionOutput::Patch(net_id(2)),
        },
        AuditionRow::Video {
            value: AuditionVideo::Stage(stage_n(1).id),
        },
        AuditionRow::Video {
            value: AuditionVideo::Unchanged,
        },
        AuditionRow::PatchCues {
            value: AuditionPatchCues::Unchanged,
        },
    ] {
        round_trip(&ws, audition(row));
    }
    for row in [
        AuditionRow::Audio {
            value: AuditionOutput::Patch(PatchId(gone)),
        },
        AuditionRow::Timecode {
            value: AuditionOutput::Patch(PatchId(gone)),
        },
        AuditionRow::Midi {
            value: AuditionOutput::Patch(MidiPatchId(gone)),
        },
        AuditionRow::Network {
            value: AuditionOutput::Patch(NetworkPatchId(gone)),
        },
        AuditionRow::Video {
            value: AuditionVideo::Stage(StageId(gone)),
        },
    ] {
        let error = refused(&ws, audition(row)).to_string();
        assert!(error.contains(&gone.to_string()), "{row:?}: {error}");
    }
    // The value it has is no edit; two rows set in one gesture are both undone.
    let (mut work, mut history) = (ws.clone(), History::new());
    let same = audition(AuditionRow::Audio {
        value: AuditionOutput::Unchanged,
    });
    assert!(!history.execute(&mut work, same).unwrap());
    for row in [
        AuditionRow::Audio { value: patch },
        AuditionRow::Timecode { value: patch },
        AuditionRow::Audio {
            value: AuditionOutput::None,
        },
    ] {
        (history.execute_coalescing(&mut work, audition(row), Some("k"))).unwrap();
    }
    assert!(history.undo(&mut work).unwrap());
    assert_eq!(work, ws);
}

/// Removing the patch or stage an audition output names sends that output nowhere, never back to
/// the show's, in the same undo step, and a client is told of both.
#[test]
fn removing_an_audition_output_silences_it_and_undo_restores_both() {
    let mut ws = audition_ws();
    let desk = ws.midi_patches[0].id;
    ws.settings.audition = AuditionOutputs {
        audio: AuditionOutput::Patch(patch_id(2)),
        video: AuditionVideo::Stage(stage_n(1).id),
        midi: AuditionOutput::Patch(desk),
        timecode: AuditionOutput::Patch(patch_id(2)),
        network: AuditionOutput::Patch(net_id(2)),
        patch_cues: AuditionPatchCues::Unchanged,
    };
    let set = ws.settings.audition;
    let even_if_used = false;
    for (command, expected) in [
        (
            Command::RemovePatch {
                id: patch_id(2),
                even_if_used,
            },
            AuditionOutputs {
                audio: AuditionOutput::None,
                timecode: AuditionOutput::None,
                ..set
            },
        ),
        (
            Command::RemoveStage { id: stage_n(1).id },
            AuditionOutputs {
                video: AuditionVideo::None,
                ..set
            },
        ),
        (
            Command::RemoveMidiPatch {
                id: desk,
                even_if_used,
            },
            AuditionOutputs {
                midi: AuditionOutput::None,
                ..set
            },
        ),
        (
            Command::RemoveNetworkPatch {
                id: net_id(2),
                even_if_used,
            },
            AuditionOutputs {
                network: AuditionOutput::None,
                ..set
            },
        ),
    ] {
        let after = round_trip(&ws, command.clone());
        assert_eq!(after.settings.audition, expected, "{command:?}");
        let (upserts, deletes) = model_changes(&after, &command.footprint());
        let mut client = ws.clone();
        client.apply_changes(&upserts, &deletes).unwrap();
        assert_eq!(client, after, "{command:?}");
    }
}

// ---- Settings ----

#[test]
fn every_setting_can_be_set_and_undone() {
    let ws = workspace(vec![]);
    let key = Hotkey {
        key: "f5".into(),
        modifiers: Modifiers::default(),
    };
    for command in [
        setting(WorkspaceSetting::MinGoInterval { value: 2.5 }),
        setting(WorkspaceSetting::PanicDuration { value: 0.0 }),
        setting(WorkspaceSetting::PanicDuration { value: 60.0 }),
        setting(WorkspaceSetting::OscPort { value: 53010 }),
        setting(WorkspaceSetting::OutputMinDb { value: -72.0 }),
        setting(WorkspaceSetting::AutoNumberIncrement { value: 0.5 }),
        setting(WorkspaceSetting::Hotkey {
            key: TransportKey::Go,
            value: Some(key.clone()),
        }),
        setting(WorkspaceSetting::Hotkey {
            key: TransportKey::PauseAll,
            value: None,
        }),
    ] {
        round_trip(&ws, command);
    }
}

#[test]
fn a_setting_lands_in_its_field_and_nowhere_else() {
    let ws = workspace(vec![]);
    let changed = round_trip(&ws, setting(WorkspaceSetting::PanicDuration { value: 3.0 }));
    let mut expected = ws.clone();
    expected.settings.panic_duration = 3.0;
    assert_eq!(changed, expected);
    let changed = round_trip(
        &ws,
        setting(WorkspaceSetting::Hotkey {
            key: TransportKey::PauseAll,
            value: None,
        }),
    );
    let mut expected = ws.clone();
    expected.settings.hotkeys.pause_all = None;
    assert_eq!(changed, expected);
}

// ---- Key map (TRG-01) ----

fn plain(key: &str) -> Hotkey {
    Hotkey {
        key: key.into(),
        modifiers: Modifiers::default(),
    }
}

fn with_mods(key: &str, shift: bool, control: bool, alt: bool, command: bool) -> Hotkey {
    Hotkey {
        key: key.into(),
        modifiers: Modifiers {
            shift,
            control,
            alt,
            command,
        },
    }
}

fn set_key(key: TransportKey, value: Option<Hotkey>) -> Command {
    setting(WorkspaceSetting::Hotkey { key, value })
}

fn refusal(ws: &Workspace, command: Command) -> (&'static str, HotkeyClash, String) {
    let error = refused(ws, command);
    let message = error.to_string();
    match error {
        CommandError::HotkeyRefused { field, reason } => (field, reason, message),
        other => panic!("expected a key-map refusal, got {other:?}"),
    }
}

#[test]
fn every_selected_cue_key_can_be_set_and_undone() {
    let ws = workspace(vec![]);
    for (key, f, action) in [
        (TransportKey::LoadSelected, "f1", "load_selected"),
        (
            TransportKey::PauseResumeSelected,
            "f2",
            "pause_resume_selected",
        ),
        (TransportKey::PreviewSelected, "f6", "preview_selected"),
        (TransportKey::PanicSelected, "f7", "panic_selected"),
    ] {
        let after = round_trip(&ws, set_key(key, Some(plain(f))));
        assert_eq!(after.settings.hotkeys.action_of(&plain(f)), Some(action));
    }
    let after = round_trip(&ws, set_key(TransportKey::LoadSelected, None));
    assert_eq!(after.settings.hotkeys.load_selected, None);
}

/// QLab 5 remaps Preview and Panic Selected (only Panic All is fixed). The defaults are V and S;
/// moving one frees its chord for a cue hotkey, in the edit rules and in the engine's lookup,
/// and the chord it moves to is judged like any other workspace key.
#[test]
fn preview_and_panic_selected_remap_and_free_their_default_chords() {
    let ws = workspace(vec![]);
    assert_eq!(ws.settings.hotkeys.preview_selected, Some(plain("v")));
    assert_eq!(ws.settings.hotkeys.panic_selected, Some(plain("s")));
    let moved = round_trip(
        &ws,
        set_key(TransportKey::PreviewSelected, Some(plain("f6"))),
    );
    let moved = round_trip(&moved, set_key(TransportKey::PanicSelected, None));
    assert_eq!(moved.settings.hotkeys.action_of(&plain("v")), None);
    assert_eq!(moved.settings.hotkeys.action_of(&plain("s")), None);
    assert_eq!(
        moved.settings.hotkeys.action_of(&plain("f6")),
        Some("preview_selected")
    );
    // The map refuses a duplicate, a reserved key and (on the new keys) a cue's hotkey.
    let (field, reason, _) = refusal(
        &ws,
        set_key(TransportKey::PreviewSelected, Some(plain("space"))),
    );
    assert_eq!(field, "settings.hotkeys.preview_selected");
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.go"
        }
    );
    let (_, reason, _) = refusal(
        &ws,
        set_key(TransportKey::PanicSelected, Some(plain("escape"))),
    );
    assert_eq!(reason, HotkeyClash::Reserved);
    let (_, reason, _) = refusal(&ws, set_key(TransportKey::PanicSelected, Some(plain("v"))));
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.preview_selected"
        }
    );
    // The whole-map command swaps them in one step, which one key at a time would refuse.
    let mut swapped = ws.settings.hotkeys.clone();
    swapped.preview_selected = Some(plain("s"));
    swapped.panic_selected = Some(plain("v"));
    let after = round_trip(
        &ws,
        setting(WorkspaceSetting::Hotkeys {
            value: Box::new(swapped.clone()),
        }),
    );
    assert_eq!(after.settings.hotkeys, swapped);
}

/// The cue-editing keys are keys of the same map (TRG-07): each can be moved and cleared, and a
/// key another action has is refused in both directions.
#[test]
fn the_cue_editing_keys_are_set_cleared_and_refused_like_the_other_keys() {
    let ws = workspace(vec![]);
    for (key, default, action) in [
        (TransportKey::EditNumber, "n", "edit_number"),
        (TransportKey::EditName, "q", "edit_name"),
        (TransportKey::EditNotes, "o", "edit_notes"),
        (TransportKey::EditTarget, "t", "edit_target"),
        (TransportKey::EditPreWait, "e", "edit_pre_wait"),
        (TransportKey::EditDuration, "d", "edit_duration"),
        (TransportKey::EditPostWait, "w", "edit_post_wait"),
        (TransportKey::CycleContinue, "c", "cycle_continue"),
        (TransportKey::ToggleFlag, "f", "toggle_flag"),
    ] {
        let keys = &ws.settings.hotkeys;
        assert_eq!(keys.action_of(&plain(default)), Some(action));
        let moved = round_trip(&ws, set_key(key, Some(plain("f9"))));
        assert_eq!(moved.settings.hotkeys.action_of(&plain("f9")), Some(action));
        assert_eq!(moved.settings.hotkeys.action_of(&plain(default)), None);
        let cleared = round_trip(&ws, set_key(key, None));
        assert_eq!(cleared.settings.hotkeys.action_of(&plain(default)), None);
        let (field, reason, _) = refusal(&ws, set_key(key, Some(plain("space"))));
        assert_eq!(field, format!("settings.hotkeys.{action}"));
        assert_eq!(
            reason,
            HotkeyClash::Workspace {
                other: "settings.hotkeys.go"
            }
        );
    }
    let (_, reason, _) = refusal(&ws, set_key(TransportKey::Go, Some(plain("d"))));
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.edit_duration"
        }
    );
    let (_, reason, _) = refusal(&ws, set_key(TransportKey::EditNotes, Some(plain("up"))));
    assert_eq!(reason, HotkeyClash::Reserved);
}

#[test]
fn esc_and_up_down_with_any_modifiers_are_refused_as_workspace_keys() {
    let ws = workspace(vec![]);
    for (key, value) in [
        (TransportKey::EditName, plain("escape")),
        (
            TransportKey::Go,
            with_mods("escape", true, true, true, true),
        ),
        (TransportKey::PauseAll, plain("down")),
        (TransportKey::ResumeAll, plain("up")),
        (
            TransportKey::LoadSelected,
            with_mods("up", true, false, false, false),
        ),
        // QLab 5 refuses the arrows whatever is held, Shift-Command-Down included.
        (
            TransportKey::Go,
            with_mods("down", true, false, false, true),
        ),
        (
            TransportKey::PauseAll,
            with_mods("down", false, false, true, false),
        ),
        (
            TransportKey::ResumeAll,
            with_mods("up", false, true, false, false),
        ),
        (
            TransportKey::PreviewSelected,
            with_mods("down", true, true, true, true),
        ),
    ] {
        let (field, reason, message) = refusal(&ws, set_key(key, Some(value)));
        assert_eq!(reason, HotkeyClash::Reserved);
        assert!(message.starts_with(field), "{message}");
        assert!(message.contains("Esc is panic"), "{message}");
    }
    // Left / Right are keys like any other.
    round_trip(
        &ws,
        set_key(TransportKey::PreviewSelected, Some(plain("right"))),
    );
    // The whole map is judged the same way, and no default is an arrow.
    let mut bad = ws.settings.hotkeys.clone();
    bad.panic_selected = Some(with_mods("up", false, false, false, true));
    refusal(
        &ws,
        setting(WorkspaceSetting::Hotkeys {
            value: Box::new(bad),
        }),
    );
    assert!(
        ws.settings
            .hotkeys
            .slots()
            .iter()
            .all(|(_, k)| k.as_ref().is_none_or(|k| !is_reserved_key(k)))
    );
}

#[test]
fn a_key_already_in_the_map_is_refused_naming_its_action() {
    let ws = workspace(vec![]);
    let (field, reason, message) =
        refusal(&ws, set_key(TransportKey::PauseAll, Some(plain("space"))));
    assert_eq!(field, "settings.hotkeys.pause_all");
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.go"
        }
    );
    assert!(message.contains("settings.hotkeys.go"), "{message}");
    // A selected-cue key against a transport key, and the other way round.
    let (_, reason, _) = refusal(&ws, set_key(TransportKey::PanicSelected, Some(plain("["))));
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.pause_all"
        }
    );
    let (_, reason, _) = refusal(&ws, set_key(TransportKey::Go, Some(plain("l"))));
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.load_selected"
        }
    );
    // The same key with other modifiers is another key.
    round_trip(
        &ws,
        set_key(
            TransportKey::PauseAll,
            Some(with_mods("space", true, false, false, false)),
        ),
    );
}

#[test]
fn a_cue_hotkey_is_refused_as_a_workspace_key_naming_the_cue() {
    let mut numbered_cue = numbered(1, "12.5", audio());
    numbered_cue.triggers.hotkey = Some(plain("f6"));
    let mut child = cue(3, audio());
    child.triggers.hotkey = Some(plain("f7"));
    let ws = workspace(vec![numbered_cue, cue(2, group(vec![child]))]);
    let (field, reason, message) = refusal(
        &ws,
        set_key(TransportKey::PreviewSelected, Some(plain("f6"))),
    );
    assert_eq!(field, "settings.hotkeys.preview_selected");
    assert_eq!(
        reason,
        HotkeyClash::Cue {
            cue: cue_id(1),
            number: Some("12.5".into())
        }
    );
    assert!(message.contains("cue 12.5"), "{message}");
    // A cue without a number is named by its id; a child in a group is found.
    let (_, reason, message) = refusal(&ws, set_key(TransportKey::Go, Some(plain("f7"))));
    assert_eq!(
        reason,
        HotkeyClash::Cue {
            cue: cue_id(3),
            number: None
        }
    );
    assert!(message.contains(&cue_id(3).to_string()), "{message}");
}

#[test]
fn a_clash_the_show_was_loaded_with_does_not_block_other_key_edits() {
    // A hand-edited file: GO and Pause All share a key, Edit Name is Esc.
    let mut ws = workspace(vec![]);
    ws.settings.hotkeys.pause_all = Some(plain("space"));
    ws.settings.hotkeys.edit_name = Some(plain("escape"));
    let ws = round_trip(&ws, set_key(TransportKey::ResumeAll, Some(plain("f8"))));
    // Fixing one side of the clash is accepted, and so is undoing the fix.
    round_trip(&ws, set_key(TransportKey::PauseAll, Some(plain("f9"))));
    // But the edit may not make a new one with the old key.
    let (_, reason, _) = refusal(
        &ws,
        set_key(TransportKey::PreviewSelected, Some(plain("space"))),
    );
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.go"
        }
    );
}

#[test]
fn the_whole_map_swaps_and_resets_in_one_undo_step() {
    let ws = workspace(vec![]);
    let defaults = ws.settings.hotkeys.clone();
    let mut swapped = defaults.clone();
    swapped.go = defaults.pause_all.clone();
    swapped.pause_all = defaults.go.clone();
    let after = round_trip(
        &ws,
        setting(WorkspaceSetting::Hotkeys {
            value: Box::new(swapped.clone()),
        }),
    );
    assert_eq!(after.settings.hotkeys, swapped);
    // Reset from the swapped map: one step, which one key at a time could not do.
    let reset = round_trip(
        &after,
        setting(WorkspaceSetting::Hotkeys {
            value: Box::new(defaults),
        }),
    );
    assert_eq!(reset, ws);
    // The map is judged by the same rules.
    let mut bad = swapped.clone();
    bad.edit_name = Some(plain("escape"));
    let (field, reason, _) = refusal(
        &ws,
        setting(WorkspaceSetting::Hotkeys {
            value: Box::new(bad),
        }),
    );
    assert_eq!(
        (field, reason),
        ("settings.hotkeys.edit_name", HotkeyClash::Reserved)
    );
    let mut dup = swapped;
    dup.panic_selected = Some(plain("]"));
    let (field, reason, _) = refusal(
        &ws,
        setting(WorkspaceSetting::Hotkeys {
            value: Box::new(dup),
        }),
    );
    // The changed key is the one refused, naming the key it clashes with.
    assert_eq!(field, "settings.hotkeys.panic_selected");
    assert_eq!(
        reason,
        HotkeyClash::Workspace {
            other: "settings.hotkeys.resume_all"
        }
    );
    // A bad key name in the map is refused like a single key's.
    let mut named = ws.settings.hotkeys.clone();
    named.load_selected = Some(plain("L"));
    assert!(matches!(
        refused(
            &ws,
            setting(WorkspaceSetting::Hotkeys {
                value: Box::new(named)
            })
        ),
        CommandError::InvalidModel(_)
    ));
}

#[test]
fn undo_puts_back_a_key_the_rules_would_refuse_now() {
    // A key set to Esc, as a hand edit could leave it; clearing it and undoing restores Esc.
    let mut ws = workspace(vec![]);
    ws.settings.hotkeys.edit_name = Some(plain("escape"));
    round_trip(&ws, set_key(TransportKey::EditName, None));
    // A cue hotkey that became a key of the map later: clearing the key and undoing works.
    let mut c = cue(1, audio());
    c.triggers.hotkey = Some(plain("l"));
    let ws = workspace(vec![c]);
    let after = round_trip(&ws, set_key(TransportKey::LoadSelected, None));
    // With L free, the cue fires from it; undone, the workspace key wins again (K1b).
    assert_eq!(after.cues_with_hotkey(&plain("l")), vec![cue_id(1)]);
    assert!(ws.cues_with_hotkey(&plain("l")).is_empty());
}

fn osc_ws() -> Workspace {
    let mut ws = workspace(vec![]);
    ws.settings.osc_access = OscAccess::new_workspace(1234);
    ws
}

fn rights(view: bool, edit: bool, control: bool) -> OscRights {
    OscRights {
        view,
        edit,
        control,
    }
}

fn add_pass(index: usize, passcode: &str, rights: OscRights) -> Command {
    Command::AddOscPasscode {
        index,
        passcode: passcode.into(),
        rights,
    }
}

fn remove_pass(passcode: &str) -> Command {
    Command::RemoveOscPasscode {
        passcode: passcode.into(),
    }
}

fn set_rights(passcode: Option<&str>, rights: OscRights) -> Command {
    Command::SetOscRights {
        target: match passcode {
            Some(p) => OscRightsTarget::Passcode { passcode: p.into() },
            None => OscRightsTarget::NoPasscode,
        },
        rights,
    }
}

#[test]
fn passcodes_can_be_added_removed_and_given_rights_and_each_is_undone() {
    let ws = osc_ws();
    // Add: at the front, in the middle (index = length), position kept by undo.
    let after = round_trip(&ws, add_pass(0, "5678", rights(true, false, false)));
    assert_eq!(after.settings.osc_access.passcodes[0].passcode, "5678");
    assert_eq!(after.settings.osc_access.passcodes[1].passcode, "1234");
    let after = round_trip(&ws, add_pass(1, "5678", OscRights::ALL));
    assert_eq!(after.settings.osc_access.passcodes[1].passcode, "5678");
    // Remove: the row comes back where it was, with its rights.
    let two = after;
    let after = round_trip(&two, remove_pass("1234"));
    assert_eq!(after.settings.osc_access.passcodes.len(), 1);
    // Even the last row can go (undo brings it back).
    round_trip(&ws, remove_pass("1234"));
    // Rights of a row and of No Passcode.
    let after = round_trip(&ws, set_rights(Some("1234"), rights(true, true, false)));
    assert_eq!(
        after.settings.osc_access.passcodes[0].rights,
        rights(true, true, false)
    );
    let after = round_trip(&ws, set_rights(None, rights(true, false, false)));
    assert_eq!(
        after.settings.osc_access.no_passcode,
        rights(true, false, false)
    );
    assert!(!after.settings.osc_access.requires_passcode());
}

#[test]
fn osc_table_commands_land_in_the_settings_footprint() {
    let ws = osc_ws();
    for command in [
        add_pass(0, "5678", OscRights::ALL),
        remove_pass("1234"),
        set_rights(None, OscRights::ALL),
    ] {
        assert!(command.footprint().settings);
        let mut work = ws.clone();
        work.apply(command).unwrap();
    }
}

#[test]
fn a_table_edit_is_announced_as_a_settings_upsert_carrying_the_table() {
    let mut ws = osc_ws();
    let command = add_pass(1, "42", rights(true, true, false));
    ws.apply(command.clone()).unwrap();
    let (upserts, deletes) = model_changes(&ws, &command.footprint());
    assert!(deletes.is_empty());
    assert!(matches!(
        upserts.as_slice(),
        [Upsert::Settings { settings, .. }] if settings.osc_access == ws.settings.osc_access
    ));
}

#[test]
fn bad_passcodes_and_rights_are_refused_and_change_nothing() {
    let ws = osc_ws();
    for passcode in [
        "",
        "12a4",
        "abcd",
        "١٢٣٤",
        &"9".repeat(MAX_OSC_PASSCODE_DIGITS + 1),
    ] {
        assert!(
            matches!(
                refused(&ws, add_pass(0, passcode, OscRights::ALL)),
                CommandError::InvalidValue(_)
            ),
            "{passcode:?}"
        );
    }
    // The longest allowed one is fine.
    round_trip(
        &ws,
        add_pass(0, &"9".repeat(MAX_OSC_PASSCODE_DIGITS), OscRights::ALL),
    );
    // A repeat, a missing row, an index past the end.
    assert!(matches!(
        refused(&ws, add_pass(0, "1234", OscRights::ALL)),
        CommandError::InvalidValue(_)
    ));
    assert!(matches!(
        refused(&ws, remove_pass("9999")),
        CommandError::InvalidValue(_)
    ));
    assert!(matches!(
        refused(&ws, set_rights(Some("9999"), OscRights::ALL)),
        CommandError::InvalidValue(_)
    ));
    assert!(matches!(
        refused(&ws, add_pass(3, "5678", OscRights::ALL)),
        CommandError::IndexOutOfRange { .. }
    ));
    // Edit or Control without View.
    for bad in [rights(false, true, false), rights(false, false, true)] {
        for command in [
            add_pass(0, "5678", bad),
            set_rights(Some("1234"), bad),
            set_rights(None, bad),
        ] {
            assert!(matches!(
                refused(&ws, command),
                CommandError::InvalidValue(_)
            ));
        }
    }
    // The error never repeats a passcode.
    let text = refused(&ws, remove_pass("9999")).to_string();
    assert!(!text.contains("9999"));
}

#[test]
fn the_table_holds_at_most_sixteen_passcodes() {
    let mut ws = workspace(vec![]);
    for n in 0..MAX_OSC_PASSCODES {
        ws.apply(add_pass(n, &format!("{n}"), OscRights::ALL))
            .unwrap();
    }
    assert!(matches!(
        refused(&ws, add_pass(0, "99", OscRights::ALL)),
        CommandError::InvalidValue(_)
    ));
}

#[test]
fn setting_the_same_rights_is_not_an_edit() {
    let ws = osc_ws();
    let mut work = ws.clone();
    let mut history = History::new();
    assert!(
        !history
            .execute(&mut work, set_rights(None, OscRights::NONE))
            .unwrap()
    );
    assert!(
        !history
            .execute(&mut work, set_rights(Some("1234"), OscRights::ALL))
            .unwrap()
    );
    assert!(!history.can_undo());
}

/// A passcode that is not digits came from a file made before the table existed (migration
/// keeps it). Undo and redo of edits around it work, and it can be removed and put back.
#[test]
fn a_legacy_passcode_survives_edits_and_undo() {
    let mut ws = osc_ws();
    ws.settings.osc_access.passcodes.push(OscPasscode {
        passcode: "hunter2".into(),
        rights: OscRights::ALL,
    });
    round_trip_unchecked(&ws, remove_pass("hunter2"));
    // An unrelated setting is still accepted next to it.
    let mut work = ws.clone();
    work.apply(setting(WorkspaceSetting::PanicDuration { value: 3.0 }))
        .unwrap();
    // Removing and undoing puts it back although a new one like it would be refused.
    let mut history = History::new();
    history.execute(&mut work, remove_pass("hunter2")).unwrap();
    assert!(history.undo(&mut work).unwrap());
    assert!(
        work.settings
            .osc_access
            .passcodes
            .iter()
            .any(|p| p.passcode == "hunter2")
    );
}

/// As `round_trip`, without the check that the result loads back clean (the legacy passcode is
/// a load warning).
fn round_trip_unchecked(ws: &Workspace, command: Command) {
    let mut work = ws.clone();
    let mut history = History::new();
    assert!(history.execute(&mut work, command).unwrap());
    assert!(history.undo(&mut work).unwrap());
    assert_eq!(&work, ws);
    assert!(history.redo(&mut work).unwrap());
    assert!(history.undo(&mut work).unwrap());
    assert_eq!(&work, ws);
}

#[test]
fn out_of_range_settings_are_refused_whole() {
    let ws = workspace(vec![]);
    for bad in [
        WorkspaceSetting::MinGoInterval { value: 10.5 },
        WorkspaceSetting::MinGoInterval { value: -1.0 },
        WorkspaceSetting::MinGoInterval { value: f64::NAN },
        WorkspaceSetting::PanicDuration { value: 61.0 },
        WorkspaceSetting::PanicDuration {
            value: f64::INFINITY,
        },
        WorkspaceSetting::OscPort { value: 0 },
        WorkspaceSetting::OutputMinDb { value: 30.0 },
        WorkspaceSetting::OutputMinDb { value: f64::NAN },
        WorkspaceSetting::AutoNumberIncrement { value: 0.0 },
        WorkspaceSetting::AutoNumberIncrement { value: 2_000_000.0 },
    ] {
        assert!(
            matches!(
                refused(&ws, setting(bad.clone())),
                CommandError::InvalidModel(_)
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn a_minimum_limit_below_its_range_is_refused_not_silently_repaired() {
    // Repair would normalise it to silence: a command must not leave anything for repair to do.
    let ws = workspace(vec![]);
    let error = refused(
        &ws,
        setting(WorkspaceSetting::OutputMinDb {
            value: -180.0 - 10.0,
        }),
    );
    assert!(matches!(error, CommandError::InvalidModel(_)));
}

#[test]
fn setting_the_value_it_already_has_is_not_an_edit() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    let same = setting(WorkspaceSetting::PanicDuration { value: 5.0 });
    assert!(!history.execute(&mut ws, same).unwrap());
    assert!(!history.can_undo());
    assert!(!history.can_redo());
}

// ---- No-op edits are not undo steps ----

#[test]
fn cue_edits_that_change_nothing_are_not_undo_steps() {
    let mut c = cue(1, CueKind::Memo);
    c.name = "A".into();
    c.number = Some("1".into());
    let mut ws = workspace(vec![c, cue(2, CueKind::Memo)]);
    let mut history = History::new();
    let noops = [
        Command::SetCueProperty {
            id: cue_id(1),
            property: CueProperty::Name { value: "A".into() },
        },
        Command::BatchSet {
            ids: vec![cue_id(1), cue_id(2)],
            property: CueProperty::Armed { value: true },
        },
        Command::SetCueNumbers {
            numbers: vec![NumberAssignment {
                id: cue_id(1),
                number: Some("1".into()),
            }],
        },
        Command::MoveCue {
            id: cue_id(1),
            index: 0,
        },
        Command::ReparentCue {
            id: cue_id(2),
            to: Position {
                list: list_id(1),
                parent: None,
                index: 1,
            },
        },
        Command::Transaction { commands: vec![] },
    ];
    for command in noops {
        assert!(
            !history.execute(&mut ws, command.clone()).unwrap(),
            "{command:?}"
        );
    }
    assert!(!history.can_undo());
}

#[test]
fn a_no_op_inside_a_transaction_adds_nothing_to_the_step() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    let mut history = History::new();
    let command = Command::Transaction {
        commands: vec![
            Command::SetCueProperty {
                id: cue_id(1),
                property: CueProperty::Armed { value: true },
            },
            Command::SetCueProperty {
                id: cue_id(1),
                property: CueProperty::Name { value: "B".into() },
            },
        ],
    };
    assert!(history.execute(&mut ws, command).unwrap());
    assert_eq!(history.undo_len(), 1);
    let Some(Command::Transaction { commands }) = history.peek_undo() else {
        panic!("not a transaction");
    };
    assert_eq!(commands.len(), 1);
}

#[test]
fn a_no_op_does_not_clear_redo() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    let mut history = History::new();
    let name = |v: &str| Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Name { value: v.into() },
    };
    history.execute(&mut ws, name("B")).unwrap();
    history.undo(&mut ws).unwrap();
    assert!(history.can_redo());
    assert!(!history.execute(&mut ws, name("")).unwrap());
    assert!(history.can_redo());
}

// ---- Output patches ----

#[test]
fn a_patch_can_be_added_anywhere_and_undone() {
    let ws = workspace(vec![]);
    for index in [0, 1] {
        let after = round_trip(
            &ws,
            Command::AddPatch {
                index,
                patch: patch(2, 6),
            },
        );
        assert_eq!(after.patches.len(), 2);
        assert_eq!(after.patches[index].id, patch_id(2));
    }
}

#[test]
fn bad_patches_are_not_added() {
    let ws = workspace(vec![]);
    let add = |index, p| Command::AddPatch { index, patch: p };
    assert!(matches!(
        refused(&ws, add(2, patch(2, 2))),
        CommandError::IndexOutOfRange { index: 2, len: 1 }
    ));
    assert!(matches!(
        refused(&ws, add(0, patch(1, 2))),
        CommandError::DuplicatePatchId(_)
    ));
    assert!(matches!(
        refused(&ws, add(0, patch(2, 0))),
        CommandError::InvalidModel(_)
    ));
    assert!(matches!(
        refused(&ws, add(0, patch(2, 129))),
        CommandError::InvalidModel(_)
    ));
    let mut loud = patch(2, 2);
    loud.master_db = 40.0;
    assert!(matches!(
        refused(&ws, add(0, loud)),
        CommandError::InvalidModel(_)
    ));
}

#[test]
fn an_unused_patch_can_be_removed_and_comes_back_in_place() {
    let mut ws = workspace(vec![]);
    ws.patches.push(patch(2, 4));
    ws.patches.push(patch(3, 2));
    let after = round_trip(
        &ws,
        Command::RemovePatch {
            id: patch_id(2),
            even_if_used: false,
        },
    );
    assert_eq!(
        after.patches.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![patch_id(1), patch_id(3)]
    );
}

#[test]
fn a_patch_a_cue_uses_cannot_be_removed() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo), audio_on(7, 1)]);
    ws.patches.push(patch(2, 2));
    let remove = |id| Command::RemovePatch {
        id: patch_id(id),
        even_if_used: false,
    };
    assert_eq!(
        refused(&ws, remove(1)),
        CommandError::PatchInUse {
            patch: patch_id(1),
            cue: cue_id(7)
        }
    );
    // A cue inside a group counts.
    let mut nested = workspace(vec![cue(1, group(vec![audio_on(8, 1)]))]);
    nested.patches.push(patch(2, 2));
    assert!(matches!(
        refused(&nested, remove(1)),
        CommandError::PatchInUse { .. }
    ));
    // Another patch is free.
    round_trip(&ws, remove(2));
    assert!(matches!(
        refused(&ws, remove(9)),
        CommandError::PatchNotFound(_)
    ));
}

#[test]
fn removing_a_patch_in_use_is_possible_only_when_forced() {
    let ws = workspace(vec![audio_on(7, 1)]);
    let after = round_trip(
        &ws,
        Command::RemovePatch {
            id: patch_id(1),
            even_if_used: true,
        },
    );
    assert!(after.patches.is_empty());
}

#[test]
fn undoing_an_add_that_fixed_a_dangling_cue_is_not_blocked_by_the_cue() {
    // The cue points at a patch the workspace lacks (a broken cue). Adding the patch mends it;
    // undo must still take the patch away again, exactly.
    let mut ws = workspace(vec![audio_on(7, 5)]);
    let mut history = History::new();
    let before = ws.clone();
    history
        .execute(
            &mut ws,
            Command::AddPatch {
                index: 1,
                patch: patch(5, 2),
            },
        )
        .unwrap();
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(ws.patches.len(), 2);
}

#[test]
fn patches_can_be_moved_and_a_move_in_place_is_not_an_edit() {
    let mut ws = workspace(vec![]);
    ws.patches.push(patch(2, 2));
    ws.patches.push(patch(3, 2));
    let moved = round_trip(
        &ws,
        Command::MovePatch {
            id: patch_id(1),
            index: 2,
        },
    );
    assert_eq!(
        moved.patches.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![patch_id(2), patch_id(3), patch_id(1)]
    );
    let mut history = History::new();
    assert!(
        !history
            .execute(
                &mut ws,
                Command::MovePatch {
                    id: patch_id(2),
                    index: 1
                }
            )
            .unwrap()
    );
    assert!(matches!(
        refused(
            &ws,
            Command::MovePatch {
                id: patch_id(1),
                index: 3
            }
        ),
        CommandError::IndexOutOfRange { index: 3, len: 2 }
    ));
    assert!(matches!(
        refused(
            &ws,
            Command::MovePatch {
                id: patch_id(9),
                index: 0
            }
        ),
        CommandError::PatchNotFound(_)
    ));
}

#[test]
fn patch_properties_can_be_edited_and_undone() {
    let ws = workspace(vec![]);
    for property in [
        PatchProperty::Name {
            value: "FOH".into(),
        },
        PatchProperty::MasterDb { value: -6.0 },
        PatchProperty::OutputLevel {
            output: 1,
            value: -3.0,
        },
        PatchProperty::OutputMute {
            output: 0,
            value: true,
        },
        PatchProperty::OutputPolarity {
            output: 0,
            value: true,
        },
        PatchProperty::OutputName {
            output: 1,
            value: "Sub".into(),
        },
    ] {
        round_trip(&ws, patch_prop(1, property));
    }
}

#[test]
fn an_output_name_is_checked_as_a_patch_name_is() {
    let ws = workspace(vec![]);
    let name = |output, value: &str| {
        patch_prop(
            1,
            PatchProperty::OutputName {
                output,
                value: value.into(),
            },
        )
    };
    let named = round_trip(&ws, name(0, "Left\nfill"));
    assert_eq!(named.patches[0].outputs[0].name, "Left\nfill");
    assert_eq!(
        named.patches[0].outputs[1].name, "",
        "the other output keeps its number"
    );
    for bad in ["x".repeat(1025), "tab\there".to_owned()] {
        assert!(
            matches!(refused(&ws, name(0, &bad)), CommandError::InvalidValue(_)),
            "{bad:?}"
        );
    }
    assert!(matches!(
        refused(&ws, name(2, "C")),
        CommandError::PatchOutputOutOfRange { output: 2, .. }
    ));
}

/// The name limit holds on every path that sets output names: a new patch and the whole
/// outputs list are refused with an over-long or control-character name; an undo may put
/// back what a loaded file had.
#[test]
fn output_names_are_checked_on_add_patch_and_the_outputs_property() {
    let ws = workspace(vec![]);
    for bad in ["x".repeat(1025), "bell\u{7}".to_owned()] {
        let mut outputs = ws.patches[0].outputs.clone();
        outputs[1].name.clone_from(&bad);
        assert!(
            matches!(
                refused(
                    &ws,
                    patch_prop(
                        1,
                        PatchProperty::Outputs {
                            value: outputs.clone()
                        }
                    )
                ),
                CommandError::InvalidValue(_)
            ),
            "outputs {bad:?}"
        );
        let mut patch = ws.patches[0].clone();
        patch.id = PatchId(uuid::Uuid::from_u128(99));
        patch.outputs = outputs;
        assert!(
            matches!(
                refused(&ws, Command::AddPatch { index: 1, patch }),
                CommandError::InvalidValue(_)
            ),
            "add patch {bad:?}"
        );
    }
    let mut named = ws.patches[0].outputs.clone();
    named[0].name = "Left".into();
    let after = round_trip(&ws, patch_prop(1, PatchProperty::Outputs { value: named }));
    assert_eq!(after.patches[0].outputs[0].name, "Left");
}

#[test]
fn muting_an_output_keeps_its_level() {
    let ws = workspace(vec![]);
    let after = round_trip(
        &ws,
        patch_prop(
            1,
            PatchProperty::OutputMute {
                output: 0,
                value: true,
            },
        ),
    );
    assert_eq!(after.patches[0].outputs[0].level_db, 0.0);
    assert!(after.patches[0].outputs[0].mute);
}

#[test]
fn the_channel_count_grows_and_shrinks_and_undo_restores_what_shrinking_dropped() {
    let mut ws = workspace(vec![]);
    ws.patches[0].outputs[1].level_db = -9.0;
    ws.patches[0].outputs[1].polarity_inverted = true;
    let grown = round_trip(&ws, patch_prop(1, PatchProperty::ChannelCount { value: 4 }));
    assert_eq!(grown.patches[0].outputs.len(), 4);
    assert_eq!(grown.patches[0].outputs[3].level_db, 0.0);
    assert_eq!(grown.patches[0].outputs[1].level_db, -9.0);
    let shrunk = round_trip(&ws, patch_prop(1, PatchProperty::ChannelCount { value: 1 }));
    assert_eq!(shrunk.patches[0].outputs.len(), 1);
    // Shrink, then undo: the dropped output is back with its settings.
    let mut work = ws.clone();
    let mut history = History::new();
    history
        .execute(
            &mut work,
            patch_prop(1, PatchProperty::ChannelCount { value: 1 }),
        )
        .unwrap();
    history.undo(&mut work).unwrap();
    assert_eq!(work.patches[0].outputs[1], ws.patches[0].outputs[1]);
}

#[test]
fn shrinking_a_patch_leaves_cue_routing_to_the_dropped_outputs() {
    let ws = workspace(vec![audio_on(7, 1)]);
    let shrunk = round_trip(&ws, patch_prop(1, PatchProperty::ChannelCount { value: 1 }));
    // Routing beyond the patch is kept on purpose (silent at runtime): only a warning.
    assert_eq!(shrunk.cue_lists[0].cues, ws.cue_lists[0].cues);
}

/// QLab 5 (manual p. 189): a patch has 1 to 128 cue outputs. 128 is accepted and 129 refused
/// on every command path that sets the count (channel count, every output at once, a new
/// patch), and undo and redo put a 128-output patch back exactly.
#[test]
fn a_patch_has_1_to_128_outputs_on_every_command_path() {
    let ws = workspace(vec![]);
    let wide = round_trip(
        &ws,
        patch_prop(1, PatchProperty::ChannelCount { value: 128 }),
    );
    assert_eq!(wide.patches[0].outputs.len(), 128);
    let wide = round_trip(
        &ws,
        patch_prop(
            1,
            PatchProperty::Outputs {
                value: vec![patch_output(); 128],
            },
        ),
    );
    assert_eq!(wide.patches[0].outputs.len(), 128);
    // Undo of a shrink from 128 puts every output back.
    let shrunk = round_trip(
        &wide,
        patch_prop(1, PatchProperty::ChannelCount { value: 2 }),
    );
    assert_eq!(shrunk.patches[0].outputs.len(), 2);
    assert!(matches!(
        refused(
            &wide,
            patch_prop(1, PatchProperty::ChannelCount { value: 129 })
        ),
        CommandError::InvalidValue(_)
    ));
    // A new patch, and the undo of its removal.
    let added = round_trip(
        &ws,
        Command::AddPatch {
            index: 1,
            patch: common::patch(2, 128),
        },
    );
    assert_eq!(added.patches[1].outputs.len(), 128);
    round_trip(
        &added,
        Command::RemovePatch {
            id: patch_id(2),
            even_if_used: false,
        },
    );
    assert!(matches!(
        refused(
            &ws,
            Command::AddPatch {
                index: 1,
                patch: common::patch(2, 129),
            },
        ),
        CommandError::InvalidModel(_)
    ));
}

#[test]
fn bad_patch_edits_are_refused() {
    let ws = workspace(vec![]);
    for (property, want) in [
        (PatchProperty::ChannelCount { value: 0 }, "value"),
        (PatchProperty::ChannelCount { value: 129 }, "value"),
        (PatchProperty::ChannelCount { value: usize::MAX }, "value"),
        (PatchProperty::Outputs { value: vec![] }, "model"),
        (
            PatchProperty::Outputs {
                value: vec![patch_output(); 129],
            },
            "model",
        ),
        (PatchProperty::MasterDb { value: 20.0 }, "model"),
        (PatchProperty::MasterDb { value: f64::NAN }, "model"),
        (
            PatchProperty::OutputLevel {
                output: 0,
                value: 13.0,
            },
            "model",
        ),
        (
            PatchProperty::OutputLevel {
                output: 2,
                value: 0.0,
            },
            "range",
        ),
        (
            PatchProperty::OutputMute {
                output: usize::MAX,
                value: true,
            },
            "range",
        ),
    ] {
        let error = refused(&ws, patch_prop(1, property.clone()));
        let kind = match error {
            CommandError::InvalidValue(_) => "value",
            CommandError::InvalidModel(_) => "model",
            CommandError::PatchOutputOutOfRange { .. } => "range",
            other => panic!("{property:?}: {other}"),
        };
        assert_eq!(kind, want, "{property:?}");
    }
    assert!(matches!(
        refused(
            &ws,
            patch_prop(9, PatchProperty::Name { value: "x".into() })
        ),
        CommandError::PatchNotFound(_)
    ));
}

#[test]
fn a_patch_edit_to_the_same_value_is_not_an_edit() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    for property in [
        PatchProperty::Name {
            value: "Main".into(),
        },
        PatchProperty::ChannelCount { value: 2 },
        PatchProperty::OutputLevel {
            output: 0,
            value: 0.0,
        },
        PatchProperty::Outputs {
            value: vec![patch_output(); 2],
        },
    ] {
        assert!(
            !history
                .execute(&mut ws, patch_prop(1, property.clone()))
                .unwrap(),
            "{property:?}"
        );
    }
    assert!(!history.can_undo());
}

fn crosspoint(output: u32, device_output: u32, value: Option<f64>) -> PatchProperty {
    PatchProperty::Crosspoint {
        output,
        device_output,
        value,
    }
}

fn xp(output: u32, device_output: u32, db: f64) -> PatchCrosspoint {
    PatchCrosspoint {
        output,
        device_output,
        db,
    }
}

/// AUD-07: a patch's routing matrix, cell by cell and whole, each edit undone and redone
/// exactly; a cell set back to the mapping (`None`) leaves the list.
#[test]
fn crosspoints_and_device_outputs_can_be_edited_and_undone() {
    let ws = workspace(vec![]);
    let after = round_trip(&ws, patch_prop(1, crosspoint(0, 3, Some(-6.0))));
    assert_eq!(after.patches[0].crosspoints, vec![xp(0, 3, -6.0)]);
    // Kept sorted whatever order cells are typed in.
    let after = round_trip(&after, patch_prop(1, crosspoint(0, 1, Some(SILENCE_DB))));
    let after = round_trip(&after, patch_prop(1, crosspoint(1, 0, Some(-3.0))));
    assert_eq!(
        after.patches[0].crosspoints,
        vec![xp(0, 1, SILENCE_DB), xp(0, 3, -6.0), xp(1, 0, -3.0)]
    );
    let back = round_trip(&after, patch_prop(1, crosspoint(0, 3, None)));
    assert_eq!(back.patches[0].crosspoint(0, 3), None);
    let whole = round_trip(
        &after,
        patch_prop(
            1,
            PatchProperty::Crosspoints {
                value: vec![xp(1, 1, -12.0)],
            },
        ),
    );
    assert_eq!(whole.patches[0].crosspoints, vec![xp(1, 1, -12.0)]);

    let level = round_trip(
        &ws,
        patch_prop(
            1,
            PatchProperty::DeviceOutputLevel {
                device_output: 5,
                value: -10.0,
            },
        ),
    );
    let muted = round_trip(
        &level,
        patch_prop(
            1,
            PatchProperty::DeviceOutputMute {
                device_output: 5,
                value: true,
            },
        ),
    );
    assert_eq!(
        muted.patches[0].device_output(5),
        DeviceOutputLevel {
            device_output: 5,
            level_db: -10.0,
            mute: true,
            solo: false,
            chain: Default::default(),
        }
    );
    // A solo is its own flag: the entry stays while only it differs from the default, clearing it
    // takes the entry out, and an undo puts it back.
    let mut soloed = ws.clone();
    let mut history = History::new();
    for value in [true, false] {
        let property = PatchProperty::DeviceOutputSolo {
            device_output: 7,
            value,
        };
        assert!(
            history
                .execute(&mut soloed, patch_prop(1, property))
                .unwrap()
        );
        assert_eq!(soloed.patches[0].device_output(7).solo, value);
    }
    assert!(soloed.patches[0].device_outputs.is_empty());
    assert_clean(&soloed);
    history.undo(&mut soloed).unwrap();
    assert!(soloed.patches[0].device_output(7).solo);
    // Back at 0 dB and unmuted, the entry goes: a patch nobody touched lists none.
    let mut work = muted.clone();
    let mut history = History::new();
    for property in [
        PatchProperty::DeviceOutputMute {
            device_output: 5,
            value: false,
        },
        PatchProperty::DeviceOutputLevel {
            device_output: 5,
            value: 0.0,
        },
    ] {
        assert!(history.execute(&mut work, patch_prop(1, property)).unwrap());
    }
    assert!(work.patches[0].device_outputs.is_empty());
    assert_clean(&work);
    history.undo(&mut work).unwrap();
    history.undo(&mut work).unwrap();
    assert_eq!(work, muted);
    round_trip(
        &ws,
        patch_prop(
            1,
            PatchProperty::DeviceOutputs {
                value: vec![DeviceOutputLevel {
                    device_output: 2,
                    level_db: -6.0,
                    mute: true,
                    solo: false,
                    chain: Default::default(),
                }],
            },
        ),
    );
}

/// Every path that sets a crosspoint or device-output level keeps it within the limits and the
/// pairs within what a patch can have; a refusal changes nothing.
#[test]
fn bad_crosspoint_and_device_output_edits_are_refused() {
    let ws = workspace(vec![]);
    let device = |device_output, value| PatchProperty::DeviceOutputLevel {
        device_output,
        value,
    };
    for (property, want) in [
        (crosspoint(128, 0, Some(0.0)), "value"),
        (crosspoint(0, 64, Some(0.0)), "value"),
        (crosspoint(u32::MAX, u32::MAX, None), "value"),
        (crosspoint(0, 0, Some(13.0)), "model"),
        (crosspoint(0, 0, Some(f64::INFINITY)), "model"),
        (device(64, 0.0), "value"),
        (device(0, 13.0), "model"),
        (
            PatchProperty::DeviceOutputMute {
                device_output: u32::MAX,
                value: true,
            },
            "value",
        ),
        // Unsorted, repeated or out of range: refused whole, not repaired.
        (
            PatchProperty::Crosspoints {
                value: vec![xp(1, 0, 0.0), xp(0, 0, 0.0)],
            },
            "model",
        ),
        (
            PatchProperty::Crosspoints {
                value: vec![xp(0, 0, 0.0), xp(0, 0, -6.0)],
            },
            "model",
        ),
        (
            PatchProperty::Crosspoints {
                value: vec![xp(0, 64, 0.0)],
            },
            "model",
        ),
        (
            PatchProperty::Crosspoints {
                value: vec![xp(0, 0, 0.0); 128 * 64 + 1],
            },
            "value",
        ),
        (
            PatchProperty::DeviceOutputs {
                value: vec![
                    DeviceOutputLevel {
                        device_output: 1,
                        level_db: 0.0,
                        mute: true,
                        solo: false,
                        chain: Default::default(),
                    };
                    2
                ],
            },
            "model",
        ),
        (
            PatchProperty::DeviceOutputs {
                value: vec![
                    DeviceOutputLevel {
                        device_output: 0,
                        level_db: 0.0,
                        mute: true,
                        solo: false,
                        chain: Default::default(),
                    };
                    65
                ],
            },
            "value",
        ),
    ] {
        let error = refused(&ws, patch_prop(1, property.clone()));
        let kind = match error {
            CommandError::InvalidValue(_) => "value",
            CommandError::InvalidModel(_) => "model",
            other => panic!("{property:?}: {other}"),
        };
        assert_eq!(kind, want, "{property:?}");
    }
    // Within MAX_DB but above the workspace maximum, or below its minimum: put at the limit.
    let mut low = ws.clone();
    low.settings.output_max_db = -6.0;
    low.patches[0].limit_levels(low.settings.limits());
    let after = round_trip(&low, patch_prop(1, crosspoint(0, 0, Some(6.0))));
    assert_eq!(after.patches[0].crosspoint(0, 0), Some(-6.0));
    let after = round_trip(&low, patch_prop(1, crosspoint(0, 0, Some(-70.0))));
    assert_eq!(after.patches[0].crosspoint(0, 0), Some(SILENCE_DB));
    let after = round_trip(&low, patch_prop(1, device(3, 6.0)));
    assert_eq!(after.patches[0].device_output(3).level_db, -6.0);
}

#[test]
fn a_crosspoint_or_device_output_edit_to_the_same_value_is_not_an_edit() {
    let mut ws = workspace(vec![]);
    ws.patches[0].crosspoints = vec![xp(0, 1, -6.0)];
    let mut history = History::new();
    for property in [
        crosspoint(0, 1, Some(-6.0)),
        crosspoint(1, 1, None),
        PatchProperty::DeviceOutputLevel {
            device_output: 3,
            value: 0.0,
        },
        PatchProperty::DeviceOutputMute {
            device_output: 3,
            value: false,
        },
        PatchProperty::Crosspoints {
            value: vec![xp(0, 1, -6.0)],
        },
        PatchProperty::DeviceOutputs { value: vec![] },
    ] {
        assert!(
            !history
                .execute(&mut ws, patch_prop(1, property.clone()))
                .unwrap(),
            "{property:?}"
        );
    }
    assert!(!history.can_undo());
}

/// A drag on a crosspoint's level is one undo step; a typed level after it is another.
#[test]
fn a_drag_on_a_crosspoint_is_one_undo_step() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    for db in [-1.0, -2.0, -3.0] {
        history
            .execute_coalescing(
                &mut ws,
                patch_prop(1, crosspoint(0, 1, Some(db))),
                Some("k"),
            )
            .unwrap();
    }
    history
        .execute(&mut ws, patch_prop(1, crosspoint(0, 2, Some(-4.0))))
        .unwrap();
    history.undo(&mut ws).unwrap();
    assert_eq!(ws.patches[0].crosspoints, vec![xp(0, 1, -3.0)]);
    history.undo(&mut ws).unwrap();
    assert!(ws.patches[0].crosspoints.is_empty());
    assert!(!history.can_undo());
}

/// Narrowing the volume limits takes crosspoints and device outputs with it, in one step.
#[test]
fn narrowing_the_maximum_limits_crosspoints_and_device_outputs() {
    let mut ws = workspace(vec![]);
    ws.patches[0].crosspoints = vec![xp(0, 1, 6.0), xp(1, 0, -12.0)];
    ws.patches[0].device_outputs = vec![DeviceOutputLevel {
        device_output: 1,
        level_db: 9.0,
        mute: true,
        solo: false,
        chain: Default::default(),
    }];
    let clamps = ws.limit_clamps(LevelLimits {
        max_db: 0.0,
        min_db: -60.0,
    });
    // One command per list, not per entry.
    assert_eq!(clamps.len(), 2, "{clamps:?}");
    let mut history = History::new();
    let mut commands = clamps;
    commands.push(setting(WorkspaceSetting::OutputMaxDb { value: 0.0 }));
    history
        .execute(&mut ws, Command::Transaction { commands })
        .unwrap();
    assert_eq!(
        ws.patches[0].crosspoints,
        vec![xp(0, 1, 0.0), xp(1, 0, -12.0)]
    );
    assert_eq!(ws.patches[0].device_output(1).level_db, 0.0);
    assert!(ws.patches[0].device_output(1).mute);
    history.undo(&mut ws).unwrap();
    assert_eq!(ws.patches[0].crosspoint(0, 1), Some(6.0));
    assert_eq!(ws.patches[0].device_output(1).level_db, 9.0);
}

/// A dense matrix (128 cue outputs by 64 device outputs, every crosspoint at -50 dB) under a
/// minimum raised to -40 dB: the limit change is the setting and one whole-list command per patch
/// list, not one per crosspoint (each of which would check the whole patch: seconds on the control
/// thread), every crosspoint goes silent, and one undo brings each back.
#[test]
fn raising_the_minimum_over_a_dense_matrix_is_one_command_per_list() {
    let mut ws = workspace(vec![]);
    let patch = &mut ws.patches[0];
    patch.outputs = vec![patch_output(); 128];
    patch.crosspoints = (0..128)
        .flat_map(|o| (0..64).map(move |d| xp(o, d, -50.0)))
        .collect();
    patch.device_outputs = (0..64)
        .map(|d| DeviceOutputLevel {
            device_output: d,
            level_db: -50.0,
            mute: false,
            solo: false,
            chain: Default::default(),
        })
        .collect();
    let before = ws.clone();
    let mut limits = ws.settings.limits();
    limits.min_db = -40.0;
    let clamps = ws.limit_clamps(limits);
    assert_eq!(
        clamps.len(),
        2,
        "one crosspoint list and one device-output list"
    );
    let mut commands = clamps;
    commands.push(setting(WorkspaceSetting::OutputMinDb { value: -40.0 }));
    let mut history = History::new();
    assert!(
        history
            .execute(&mut ws, Command::Transaction { commands })
            .unwrap()
    );
    let p = &ws.patches[0];
    assert_eq!(p.crosspoints.len(), 128 * 64);
    assert!(p.crosspoints.iter().all(|c| c.db == SILENCE_DB));
    assert!(p.device_outputs.iter().all(|d| d.level_db == SILENCE_DB));
    assert_clean(&ws);
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before, "one undo restores every cell");
}

/// A device output the maximum brings to 0 dB, unmuted, leaves the list; one already at its
/// level stays as it is.
#[test]
fn a_device_output_clamped_to_its_default_leaves_the_list() {
    let mut ws = workspace(vec![]);
    ws.patches[0].device_outputs = vec![
        DeviceOutputLevel {
            device_output: 0,
            level_db: 6.0,
            mute: false,
            solo: false,
            chain: Default::default(),
        },
        DeviceOutputLevel {
            device_output: 1,
            level_db: -6.0,
            mute: false,
            solo: false,
            chain: Default::default(),
        },
    ];
    let clamps = ws.limit_clamps(LevelLimits {
        max_db: 0.0,
        min_db: -60.0,
    });
    let [
        Command::SetPatchProperty {
            property: PatchProperty::DeviceOutputs { value },
            ..
        },
    ] = clamps.as_slice()
    else {
        panic!("{clamps:?}");
    };
    assert_eq!(value, &vec![ws.patches[0].device_outputs[1].clone()]);
}

// ---- Network patches ----

#[test]
fn network_patches_can_be_added_removed_moved_and_edited() {
    let mut ws = workspace(vec![]);
    ws.network_patches.push(net(2));
    let added = round_trip(
        &ws,
        Command::AddNetworkPatch {
            index: 1,
            patch: net(3),
        },
    );
    assert_eq!(added.network_patches[1].id, net_id(3));
    let removed = round_trip(
        &ws,
        Command::RemoveNetworkPatch {
            id: net_id(2),
            even_if_used: false,
        },
    );
    assert_eq!(removed.network_patches.len(), 1);
    let moved = round_trip(
        &ws,
        Command::MoveNetworkPatch {
            id: net_id(1),
            index: 1,
        },
    );
    assert_eq!(moved.network_patches[1].id, net_id(1));
    for property in [
        NetworkPatchProperty::Name {
            value: "Lights".into(),
        },
        NetworkPatchProperty::Host {
            value: "192.168.1.9".into(),
        },
        NetworkPatchProperty::Port { value: 9000 },
        NetworkPatchProperty::Protocol {
            value: NetworkProtocol::Tcp,
        },
    ] {
        round_trip(
            &ws,
            Command::SetNetworkPatchProperty {
                id: net_id(1),
                property,
            },
        );
    }
}

#[test]
fn bad_network_patch_edits_are_refused_or_ignored() {
    let ws = workspace(vec![network_cue(7, 1)]);
    assert!(matches!(
        refused(
            &ws,
            Command::AddNetworkPatch {
                index: 0,
                patch: net(1)
            }
        ),
        CommandError::DuplicateNetworkPatchId(_)
    ));
    assert!(matches!(
        refused(
            &ws,
            Command::AddNetworkPatch {
                index: 2,
                patch: net(2)
            }
        ),
        CommandError::IndexOutOfRange { .. }
    ));
    assert_eq!(
        refused(
            &ws,
            Command::RemoveNetworkPatch {
                id: net_id(1),
                even_if_used: false
            }
        ),
        CommandError::NetworkPatchInUse {
            patch: net_id(1),
            cue: cue_id(7)
        }
    );
    assert!(matches!(
        refused(
            &ws,
            Command::SetNetworkPatchProperty {
                id: net_id(9),
                property: NetworkPatchProperty::Port { value: 1 }
            }
        ),
        CommandError::NetworkPatchNotFound(_)
    ));
    // The same value is no edit.
    let mut work = ws.clone();
    let mut history = History::new();
    let same = Command::SetNetworkPatchProperty {
        id: net_id(1),
        property: NetworkPatchProperty::Port { value: 53000 },
    };
    assert!(!history.execute(&mut work, same).unwrap());
}

// ---- Stages ----

fn stage_n(n: u128) -> Stage {
    Stage::new(
        StageId(uuid::Uuid::from_u128(0x5000 + n)),
        format!("Stage {n}"),
        1920,
        1080,
    )
}

fn stage_prop(n: u128, property: StageProperty) -> Command {
    Command::SetStageProperty {
        id: stage_n(n).id,
        property,
    }
}

/// VID-01: stages are added, removed, moved and edited (name, size, keep-black, layer), each
/// one exact undo step; the edit names the stage in its model change.
#[test]
fn stages_can_be_added_removed_moved_and_edited() {
    let mut ws = workspace(vec![]);
    ws.stages.push(stage_n(1));
    let added = round_trip(
        &ws,
        Command::AddStage {
            index: 1,
            stage: stage_n(2),
        },
    );
    assert_eq!(added.stages[1], stage_n(2));
    let removed = round_trip(&ws, Command::RemoveStage { id: stage_n(1).id });
    assert!(removed.stages.is_empty());
    let mut two = ws.clone();
    two.stages.push(stage_n(2));
    let moved = round_trip(
        &two,
        Command::MoveStage {
            id: stage_n(1).id,
            index: 1,
        },
    );
    assert_eq!(moved.stages[1].id, stage_n(1).id);
    for property in [
        StageProperty::Name {
            value: "Cyc".into(),
        },
        StageProperty::Size {
            width: 3840,
            height: 2160,
            regions: None,
        },
        StageProperty::KeepBlack { value: false },
        StageProperty::Layer { value: 1000 },
    ] {
        round_trip(&ws, stage_prop(1, property));
    }
    // What a client is told: the stage upserted at its place, or deleted.
    let fp = Command::AddStage {
        index: 1,
        stage: stage_n(2),
    }
    .footprint();
    assert!(fp.is_model_wide());
    let (upserts, deletes) = model_changes(&added, &fp);
    assert_eq!(
        upserts,
        vec![Upsert::Stage {
            index: 1,
            stage: stage_n(2)
        }]
    );
    assert!(deletes.is_empty());
    let fp = Command::RemoveStage { id: stage_n(1).id }.footprint();
    assert_eq!(
        model_changes(&removed, &fp).1,
        vec![Delete::Stage { id: stage_n(1).id }]
    );
    // A client applying the changes ends with the same stages.
    let mut client = ws.clone();
    let (u, d) = model_changes(
        &added,
        &Command::AddStage {
            index: 1,
            stage: stage_n(2),
        }
        .footprint(),
    );
    client.apply_changes(&u, &d).unwrap();
    assert_eq!(client.stages, added.stages);
}

/// Limits hold on every path that makes or changes a stage: an add, an edit, and load (the
/// load path is `validation.rs`). A refusal changes nothing.
#[test]
fn bad_stage_edits_are_refused_and_the_same_value_is_no_edit() {
    let mut ws = workspace(vec![]);
    ws.stages.push(stage_n(1));
    assert!(matches!(
        refused(
            &ws,
            Command::AddStage {
                index: 0,
                stage: stage_n(1)
            }
        ),
        CommandError::DuplicateStageId(_)
    ));
    assert!(matches!(
        refused(
            &ws,
            Command::AddStage {
                index: 3,
                stage: stage_n(2)
            }
        ),
        CommandError::IndexOutOfRange { .. }
    ));
    let mut bad = stage_n(2);
    bad.width = 0;
    let mut high = stage_n(2);
    high.layer = MAX_STAGE_LAYER + 1;
    let mut odd = stage_n(2);
    odd.name = "a\u{7}b".into();
    for stage in [bad, high, odd] {
        assert!(matches!(
            refused(&ws, Command::AddStage { index: 0, stage }),
            CommandError::InvalidValue(_)
        ));
    }
    let mut full = workspace(vec![]);
    full.stages = (0..MAX_STAGES as u128).map(stage_n).collect();
    assert!(matches!(
        refused(
            &full,
            Command::AddStage {
                index: 0,
                stage: stage_n(999)
            }
        ),
        CommandError::InvalidValue(_)
    ));
    for property in [
        StageProperty::Size {
            width: 0,
            height: 1080,
            regions: None,
        },
        StageProperty::Size {
            width: 1920,
            height: MAX_STAGE_PIXELS + 1,
            regions: None,
        },
        StageProperty::Layer {
            value: MAX_STAGE_LAYER + 1,
        },
        StageProperty::Name {
            value: "x".repeat(1025),
        },
    ] {
        assert!(matches!(
            refused(&ws, stage_prop(1, property)),
            CommandError::InvalidValue(_)
        ));
    }
    assert!(matches!(
        refused(&ws, stage_prop(9, StageProperty::KeepBlack { value: true })),
        CommandError::StageNotFound(_)
    ));
    assert!(matches!(
        refused(&ws, Command::RemoveStage { id: stage_n(9).id }),
        CommandError::StageNotFound(_)
    ));
    let mut work = ws.clone();
    let mut history = History::new();
    let same = stage_prop(1, StageProperty::Layer { value: 1 });
    assert!(!history.execute(&mut work, same).unwrap());
}

/// Typing a stage's name sends each keystroke with one coalesce key: one undo step.
#[test]
fn renaming_a_stage_while_typing_is_one_undo_step() {
    let mut ws = workspace(vec![]);
    ws.stages.push(stage_n(1));
    let before = ws.clone();
    let mut history = History::new();
    for name in ["C", "Cy", "Cyc"] {
        history
            .execute_coalescing(
                &mut ws,
                stage_prop(1, StageProperty::Name { value: name.into() }),
                Some("stage-name"),
            )
            .unwrap();
    }
    assert_eq!(ws.stages[0].name, "Cyc");
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
    assert!(!history.can_undo());
}

// ---- Output routes and regions ----

fn route_n(n: u128) -> OutputRoute {
    OutputRoute::new(
        RouteId(uuid::Uuid::from_u128(0x6000 + n)),
        format!("Output {n}"),
        1920,
        1080,
    )
}

fn region_n(n: u128, route: Option<u128>, x: u32, width: u32) -> Region {
    Region {
        id: RegionId(uuid::Uuid::from_u128(0x7000 + n)),
        route: route.map(|r| route_n(r).id),
        x,
        y: 0,
        width,
        height: 1080,
        blend: Default::default(),
        warp: None,
    }
}

fn route_prop(n: u128, property: RouteProperty) -> Command {
    Command::SetRouteProperty {
        id: route_n(n).id,
        property,
    }
}

fn region_prop(stage: u128, region: u128, property: RegionProperty) -> Command {
    Command::SetRegionProperty {
        stage: stage_n(stage).id,
        id: region_n(region, None, 0, 1).id,
        property,
    }
}

/// The G4 workspace: Stage 1 at 3840 x 1080, region A (left half) on Output 1 and region B
/// (right half) on Output 2.
fn two_route_workspace() -> Workspace {
    let mut ws = workspace(vec![]);
    ws.routes = vec![route_n(1), route_n(2)];
    fill_guide_colours(&mut ws.routes);
    let mut stage = stage_n(1);
    stage.width = 3840;
    stage.regions = vec![
        region_n(1, Some(1), 0, 1920),
        region_n(2, Some(2), 1920, 1920),
    ];
    ws.stages.push(stage);
    ws
}

/// Routes are added, removed, moved and edited (name, size, rotation, scaling), each one exact
/// undo step; a client applying the model changes ends with the same routes and stages.
#[test]
fn routes_can_be_added_removed_moved_and_edited() {
    let ws = two_route_workspace();
    let added = round_trip(
        &ws,
        Command::AddRoute {
            index: 2,
            route: route_n(3),
            regions: Vec::new(),
        },
    );
    // The new route is given the first colour no route has, kept when the others change.
    assert_eq!(added.routes[2].guide_colour, Some(GUIDE_COLOURS[2]));
    assert_eq!(
        OutputRoute {
            guide_colour: None,
            ..added.routes[2].clone()
        },
        route_n(3)
    );
    let moved = round_trip(
        &ws,
        Command::MoveRoute {
            id: route_n(2).id,
            index: 0,
        },
    );
    assert_eq!(moved.routes[0].id, route_n(2).id);
    for property in [
        RouteProperty::Name {
            value: "Projector".into(),
        },
        RouteProperty::Size {
            width: 1,
            height: MAX_ROUTE_PIXELS,
        },
        RouteProperty::Rotation { value: 90 },
        RouteProperty::Rotation { value: 270 },
        RouteProperty::Scaling {
            value: RouteScaling::Centre,
        },
        RouteProperty::RearProjection { value: true },
    ] {
        let after = round_trip(&ws, route_prop(1, property.clone()));
        let fp = route_prop(1, property).footprint();
        assert!(fp.is_model_wide());
        let mut client = ws.clone();
        let (u, d) = model_changes(&after, &fp);
        client.apply_changes(&u, &d).unwrap();
        assert_eq!(client, after);
    }
    for (command, after) in [
        (
            Command::AddRoute {
                index: 2,
                route: route_n(3),
                regions: Vec::new(),
            },
            &added,
        ),
        (
            Command::MoveRoute {
                id: route_n(2).id,
                index: 0,
            },
            &moved,
        ),
    ] {
        let mut client = ws.clone();
        let (u, d) = model_changes(after, &command.footprint());
        client.apply_changes(&u, &d).unwrap();
        assert_eq!(&client, after);
    }
}

/// A route a damaged show file holds with a blank name can still be turned, resized and scaled;
/// only a name typed for it is checked as a name.
#[test]
fn a_route_loaded_with_a_blank_name_can_still_be_edited() {
    let mut ws = two_route_workspace();
    ws.routes[0].name = String::new();
    for property in [
        RouteProperty::Rotation { value: 90 },
        RouteProperty::Size {
            width: 1280,
            height: 720,
        },
        RouteProperty::Scaling {
            value: RouteScaling::Fit,
        },
    ] {
        round_trip(&ws, route_prop(1, property));
    }
    assert!(matches!(
        refused(
            &ws,
            route_prop(1, RouteProperty::Name { value: " ".into() })
        ),
        CommandError::InvalidValue(_)
    ));
}

/// #821 GD7, GD8: picking a guide colour changes the model (saved with the show) but is no undo
/// step: undo still names and undoes the edit before it, redo stays, and the colour stays as
/// picked. The same colour again is no change; `None` goes back to a default no other route has.
/// In a transaction it is undone with the rest.
#[test]
fn a_guide_colour_is_saved_in_the_model_but_is_no_undo_step() {
    let mut ws = two_route_workspace();
    let (first, second) = (
        ws.routes[0].shown_guide_colour(),
        ws.routes[1].shown_guide_colour(),
    );
    assert_ne!(first, second, "each route has a colour of its own");
    assert_eq!(first, GUIDE_COLOURS[0]);
    let mut history = History::new();
    let rename = route_prop(
        1,
        RouteProperty::Name {
            value: "Cyc".into(),
        },
    );
    assert!(history.execute(&mut ws, rename).unwrap());
    let orange = GuideColour([0xff, 0x82, 0x00]);
    let pick = |value| route_prop(1, RouteProperty::GuideColour { value });
    assert!(history.execute(&mut ws, pick(Some(orange))).unwrap());
    assert_eq!(ws.routes[0].guide_colour, Some(orange));
    assert_eq!(history.undo_len(), 1, "the colour is no step");
    assert_eq!(history.undo_name(), Some(StepName::RenameRoute));
    assert!(
        !history.execute(&mut ws, pick(Some(orange))).unwrap(),
        "same colour: no change"
    );
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws.routes[0].name, "Output 1");
    assert_eq!(
        ws.routes[0].guide_colour,
        Some(orange),
        "undo leaves the colour"
    );
    // A colour picked between an undo and its redo leaves the redo there; none picked is a
    // default no other route has.
    assert!(history.execute(&mut ws, pick(None)).unwrap());
    assert_eq!(ws.routes[0].guide_colour, Some(first));
    assert!(history.can_redo());
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(ws.routes[0].name, "Cyc");
    // Saved and read back with the show.
    ws.routes[1].guide_colour = Some(orange);
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.workspace.routes[1].guide_colour, Some(orange));
    assert_eq!(loaded.workspace.routes[0].guide_colour, Some(first));
    assert!(
        save_show(&ws)
            .unwrap()
            .contains("\"guide_colour\": \"#ff8200\"")
    );
    // Inside a transaction it goes with the step.
    let mut history = History::new();
    let before = ws.clone();
    let both = Command::Transaction {
        commands: vec![
            pick(Some(GuideColour([1, 2, 3]))),
            route_prop(1, RouteProperty::Rotation { value: 90 }),
        ],
    };
    assert!(history.execute(&mut ws, both).unwrap());
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
}

/// #821 GD2: a route's guide colour is its own, given when it is added and stored like a picked
/// one, so adding, removing or moving other routes never recolours it, and undo and redo of an
/// add or a remove bring the exact colour back. A route saved without one is given one at load,
/// in list order, with no warning, and keeps it.
#[test]
fn a_routes_guide_colour_does_not_follow_its_place_in_the_list() {
    let rid = |n: u128| RouteId(uuid::Uuid::from_u128(0x6000 + n));
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    let add = |index: usize, n: u128| Command::AddRoute {
        index,
        route: route_n(n),
        regions: Vec::new(),
    };
    for (i, n) in [1u128, 2, 3].into_iter().enumerate() {
        assert!(history.execute(&mut ws, add(i, n)).unwrap());
    }
    let colour_of = |ws: &Workspace, n: u128| {
        ws.routes
            .iter()
            .find(|r| r.id == rid(n))
            .and_then(|r| r.guide_colour)
    };
    let (c1, c2, c3) = (
        colour_of(&ws, 1).unwrap(),
        colour_of(&ws, 2).unwrap(),
        colour_of(&ws, 3).unwrap(),
    );
    assert_eq!(
        [c1, c2, c3],
        [GUIDE_COLOURS[0], GUIDE_COLOURS[1], GUIDE_COLOURS[2]]
    );
    // Removing the first leaves the others' colours; a route added now takes the freed one.
    assert!(
        history
            .execute(&mut ws, Command::RemoveRoute { id: rid(1) })
            .unwrap()
    );
    assert_eq!((colour_of(&ws, 2), colour_of(&ws, 3)), (Some(c2), Some(c3)));
    assert!(
        history
            .execute(
                &mut ws,
                Command::MoveRoute {
                    id: rid(3),
                    index: 0
                }
            )
            .unwrap()
    );
    assert_eq!((colour_of(&ws, 2), colour_of(&ws, 3)), (Some(c2), Some(c3)));
    assert!(history.execute(&mut ws, add(2, 4)).unwrap());
    assert_eq!(colour_of(&ws, 4), Some(c1));
    // Undo and redo are exact.
    let after = ws.clone();
    for _ in 0..6 {
        assert!(history.undo(&mut ws).unwrap());
    }
    assert!(ws.routes.is_empty());
    for _ in 0..6 {
        assert!(history.redo(&mut ws).unwrap());
    }
    assert_eq!(ws, after);
    // With all eight in use, a ninth cycles (the colour fewest routes have, the earliest).
    let mut many = workspace(vec![]);
    let mut h = History::new();
    for n in 1..=9u128 {
        assert!(h.execute(&mut many, add(n as usize - 1, n)).unwrap());
    }
    assert_eq!(colour_of(&many, 9), Some(GUIDE_COLOURS[0]));
    // Saved without a colour: given at load in list order, no warning, and kept on a save.
    let mut bare = two_route_workspace();
    bare.routes[0].guide_colour = None;
    bare.routes[1].guide_colour = Some(GUIDE_COLOURS[0]);
    let text = save_show(&bare).unwrap();
    let loaded = load_show(&text).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(
        loaded
            .workspace
            .routes
            .iter()
            .map(|r| r.guide_colour)
            .collect::<Vec<_>>(),
        vec![Some(GUIDE_COLOURS[1]), Some(GUIDE_COLOURS[0])]
    );
}

/// A guide colour reads only as `#rrggbb`: anything else in a show file refuses it as a wrong
/// value, never a panic.
#[test]
fn a_guide_colour_reads_only_as_six_hex_digits() {
    assert_eq!(
        GuideColour::parse("#00C8ff"),
        Some(GuideColour([0, 200, 255]))
    );
    for bad in [
        "",
        "#",
        "00c8ff",
        "#00c8f",
        "#00c8fff",
        "#0xc8ff",
        "#+0c8ff",
        "#00c8f\u{e9}",
    ] {
        assert_eq!(GuideColour::parse(bad), None, "{bad:?}");
    }
    let mut ws = two_route_workspace();
    ws.routes[0].guide_colour = Some(GuideColour([0, 200, 255]));
    let text = save_show(&ws).unwrap().replace("#00c8ff", "red");
    assert!(load_show(&text).is_err());
}

/// R9: removing a route its regions use is allowed; they are left with none (assumed), and the
/// undo brings the route back at its place with them on it, exactly. A client following the
/// model changes sees the same.
#[test]
fn removing_a_route_leaves_its_regions_with_none_and_undo_puts_them_back() {
    let ws = two_route_workspace();
    let removed = round_trip(&ws, Command::RemoveRoute { id: route_n(2).id });
    assert_eq!(removed.routes, vec![ws.routes[0].clone()]);
    assert_eq!(removed.stages[0].regions[0].route, Some(route_n(1).id));
    assert_eq!(removed.stages[0].regions[1].route, None);
    let fp = Command::RemoveRoute { id: route_n(2).id }.footprint();
    let (u, d) = model_changes(&removed, &fp);
    assert!(d.contains(&Delete::Route { id: route_n(2).id }));
    let mut client = ws.clone();
    client.apply_changes(&u, &d).unwrap();
    assert_eq!(client, removed);
    // The inverse is an add that takes the regions back.
    let mut work = ws.clone();
    let inverse = work
        .apply(Command::RemoveRoute { id: route_n(2).id })
        .unwrap();
    assert_eq!(
        inverse,
        Command::AddRoute {
            index: 1,
            route: ws.routes[1].clone(),
            regions: vec![region_n(2, None, 0, 1).id],
        }
    );
    let (u, d) = model_changes(&ws, &inverse.footprint());
    let mut client = removed.clone();
    client.apply_changes(&u, &d).unwrap();
    assert_eq!(client, ws);
}

/// R2, R4: limits hold on every path that makes or changes a route (load: `validation.rs`). A
/// refusal changes nothing; two routes may share a name; the same value is no edit.
#[test]
fn bad_route_edits_are_refused_and_the_same_value_is_no_edit() {
    let ws = two_route_workspace();
    assert!(matches!(
        refused(
            &ws,
            Command::AddRoute {
                index: 0,
                route: route_n(1),
                regions: Vec::new(),
            }
        ),
        CommandError::DuplicateRouteId(_)
    ));
    assert!(matches!(
        refused(
            &ws,
            Command::AddRoute {
                index: 3,
                route: route_n(3),
                regions: Vec::new(),
            }
        ),
        CommandError::IndexOutOfRange { .. }
    ));
    let bad = |f: &dyn Fn(&mut OutputRoute)| {
        let mut r = route_n(3);
        f(&mut r);
        r
    };
    for route in [
        bad(&|r| r.width = 0),
        bad(&|r| r.height = MAX_ROUTE_PIXELS + 1),
        bad(&|r| r.rotation = 45),
        bad(&|r| r.name = String::new()),
        bad(&|r| r.name = "  ".into()),
        bad(&|r| r.name = "a\u{7}".into()),
    ] {
        assert!(matches!(
            refused(
                &ws,
                Command::AddRoute {
                    index: 0,
                    route,
                    regions: Vec::new(),
                }
            ),
            CommandError::InvalidValue(_)
        ));
    }
    // A region given back must exist and have no route already.
    for regions in [
        vec![region_n(9, None, 0, 1).id],
        vec![region_n(1, None, 0, 1).id],
    ] {
        assert!(matches!(
            refused(
                &ws,
                Command::AddRoute {
                    index: 0,
                    route: route_n(3),
                    regions,
                }
            ),
            CommandError::RegionNotFound(_) | CommandError::InvalidValue(_)
        ));
    }
    let mut full = workspace(vec![]);
    full.routes = (0..MAX_ROUTES as u128).map(|n| route_n(100 + n)).collect();
    assert!(matches!(
        refused(
            &full,
            Command::AddRoute {
                index: 0,
                route: route_n(3),
                regions: Vec::new(),
            }
        ),
        CommandError::InvalidValue(_)
    ));
    for property in [
        RouteProperty::Name {
            value: String::new(),
        },
        RouteProperty::Size {
            width: 0,
            height: 1080,
        },
        RouteProperty::Size {
            width: 1920,
            height: MAX_ROUTE_PIXELS + 1,
        },
        RouteProperty::Rotation { value: 360 },
    ] {
        assert!(matches!(
            refused(&ws, route_prop(1, property)),
            CommandError::InvalidValue(_)
        ));
    }
    assert!(matches!(
        refused(&ws, Command::RemoveRoute { id: route_n(9).id }),
        CommandError::RouteNotFound(_)
    ));
    // Two routes may share a name (as two stages may).
    round_trip(
        &ws,
        route_prop(
            2,
            RouteProperty::Name {
                value: "Output 1".into(),
            },
        ),
    );
    let mut work = ws.clone();
    let mut history = History::new();
    for same in [
        route_prop(1, RouteProperty::Rotation { value: 0 }),
        route_prop(
            1,
            RouteProperty::Scaling {
                value: RouteScaling::Fill,
            },
        ),
        Command::MoveRoute {
            id: route_n(1).id,
            index: 0,
        },
    ] {
        assert!(!history.execute(&mut work, same).unwrap());
    }
}

/// G2, G3, G5, G7: regions are added, removed and edited (bounds, route), each one exact undo
/// step; a region outside its stage, on a route the workspace lacks, past 16, or with an id in
/// use anywhere is refused and changes nothing.
#[test]
fn regions_can_be_added_removed_and_edited_within_their_stage() {
    let ws = two_route_workspace();
    let added = round_trip(
        &ws,
        Command::AddRegion {
            stage: stage_n(1).id,
            index: 2,
            region: Region::whole(region_n(3, None, 0, 1).id, Some(route_n(2).id), 3840, 1080),
        },
    );
    assert_eq!(added.stages[0].regions.len(), 3);
    let removed = round_trip(
        &ws,
        Command::RemoveRegion {
            stage: stage_n(1).id,
            id: region_n(2, None, 0, 1).id,
        },
    );
    assert_eq!(removed.stages[0].regions.len(), 1);
    let none = round_trip(
        &ws,
        region_prop(1, 2, RegionProperty::Route { value: None }),
    );
    assert_eq!(none.stages[0].regions[1].route, None);
    let moved = round_trip(
        &ws,
        region_prop(
            1,
            2,
            RegionProperty::Bounds {
                x: 3839,
                y: 1079,
                width: 1,
                height: 1,
                blend: None,
            },
        ),
    );
    assert_eq!(moved.stages[0].regions[1].x, 3839);
    for (command, after) in [
        (
            region_prop(1, 2, RegionProperty::Route { value: None }),
            &none,
        ),
        (
            Command::RemoveRegion {
                stage: stage_n(1).id,
                id: region_n(2, None, 0, 1).id,
            },
            &removed,
        ),
    ] {
        let mut client = ws.clone();
        let (u, d) = model_changes(after, &command.footprint());
        client.apply_changes(&u, &d).unwrap();
        assert_eq!(&client, after);
    }
    for bounds in [
        (1, 0, 3840, 1080),
        (0, 1, 3840, 1080),
        (0, 0, 0, 1080),
        (0, 0, 10, 0),
        (u32::MAX, 0, 2, 1),
    ] {
        let (x, y, width, height) = bounds;
        assert!(matches!(
            refused(
                &ws,
                region_prop(
                    1,
                    2,
                    RegionProperty::Bounds {
                        x,
                        y,
                        width,
                        height,
                        blend: None,
                    }
                )
            ),
            CommandError::InvalidValue(_)
        ));
    }
    assert!(matches!(
        refused(
            &ws,
            region_prop(
                1,
                2,
                RegionProperty::Route {
                    value: Some(route_n(9).id)
                }
            )
        ),
        CommandError::InvalidValue(_)
    ));
    let add = |region: Region| Command::AddRegion {
        stage: stage_n(1).id,
        index: 0,
        region,
    };
    assert!(matches!(
        refused(&ws, add(region_n(1, None, 0, 10))),
        CommandError::DuplicateRegionId(_)
    ));
    assert!(matches!(
        refused(&ws, add(region_n(5, None, 3000, 1000))),
        CommandError::InvalidValue(_)
    ));
    assert!(matches!(
        refused(&ws, add(region_n(5, Some(9), 0, 10))),
        CommandError::InvalidValue(_)
    ));
    let mut full = ws.clone();
    full.stages[0].regions = (0..MAX_REGIONS as u128)
        .map(|n| region_n(100 + n, None, 0, 1))
        .collect();
    assert!(matches!(
        refused(&full, add(region_n(5, None, 0, 10))),
        CommandError::InvalidValue(_)
    ));
    // A region id is unique in the workspace, not only on its stage.
    let mut other = ws.clone();
    other.stages.push(stage_n(2));
    assert!(matches!(
        refused(
            &other,
            Command::AddRegion {
                stage: stage_n(2).id,
                index: 0,
                region: region_n(1, None, 0, 10),
            }
        ),
        CommandError::DuplicateRegionId(_)
    ));
    assert!(matches!(
        refused(
            &ws,
            Command::RemoveRegion {
                stage: stage_n(1).id,
                id: region_n(9, None, 0, 1).id,
            }
        ),
        CommandError::RegionNotFound(_)
    ));
    let mut work = ws.clone();
    let mut history = History::new();
    let same = region_prop(
        1,
        2,
        RegionProperty::Route {
            value: Some(route_n(2).id),
        },
    );
    assert!(!history.execute(&mut work, same).unwrap());
}

/// A stage added with regions has them checked as an added region is: inside it, on routes the
/// workspace has, ids unused, at most 16.
#[test]
fn a_stage_added_with_regions_has_them_checked() {
    let ws = two_route_workspace();
    let with = |regions: Vec<Region>| {
        let mut stage = stage_n(2);
        stage.regions = regions;
        Command::AddStage { index: 1, stage }
    };
    let added = round_trip(&ws, with(vec![region_n(5, Some(1), 0, 1920)]));
    assert_eq!(added.stages[1].regions.len(), 1);
    for (regions, duplicate) in [
        (vec![region_n(5, Some(9), 0, 1920)], false),
        (vec![region_n(5, None, 1, 1920)], false),
        (
            vec![region_n(5, None, 0, 10), region_n(5, None, 0, 10)],
            false,
        ),
        (
            (0..=MAX_REGIONS as u128)
                .map(|n| region_n(100 + n, None, 0, 1))
                .collect(),
            false,
        ),
        (vec![region_n(1, None, 0, 10)], true),
    ] {
        let error = refused(&ws, with(regions));
        assert!(
            matches!(
                (&error, duplicate),
                (CommandError::InvalidValue(_), false) | (CommandError::DuplicateRegionId(_), true)
            ),
            "{error:?}"
        );
    }
}

/// G6: a stage's resize scales its regions with it; one undo puts back the size and the regions
/// exactly, even where the scaling rounded. Regions given with a resize must be the stage's own.
#[test]
fn resizing_a_stage_scales_its_regions_and_one_undo_restores_both() {
    let ws = two_route_workspace();
    let half = round_trip(
        &ws,
        stage_prop(
            1,
            StageProperty::Size {
                width: 1920,
                height: 1080,
                regions: None,
            },
        ),
    );
    let a = &half.stages[0].regions[0];
    assert_eq!((a.x, a.y, a.width, a.height), (0, 0, 960, 1080));
    let b = &half.stages[0].regions[1];
    assert_eq!((b.x, b.width), (960, 960));
    // An odd size rounds; the undo is exact all the same.
    let odd = round_trip(
        &ws,
        stage_prop(
            1,
            StageProperty::Size {
                width: 7,
                height: 3,
                regions: None,
            },
        ),
    );
    for r in &odd.stages[0].regions {
        assert!(r.inside((7, 3)), "{r:?}");
    }
    let tiny = round_trip(
        &ws,
        stage_prop(
            1,
            StageProperty::Size {
                width: 1,
                height: 1,
                regions: None,
            },
        ),
    );
    assert!(tiny.stages[0].regions.iter().all(|r| r.inside((1, 1))));
    let mut foreign = ws.clone();
    foreign.stages[0].regions.pop();
    assert!(matches!(
        refused(
            &foreign,
            stage_prop(
                1,
                StageProperty::Size {
                    width: 3840,
                    height: 1080,
                    regions: Some(ws.stages[0].regions.clone()),
                },
            )
        ),
        CommandError::InvalidValue(_)
    ));
}

/// A new route's name is the next free "Output N".
#[test]
fn a_new_route_is_named_after_the_highest_output_number() {
    assert_eq!(next_route_name(&[]), "Output 1");
    let mut routes = vec![route_n(1), route_n(4)];
    assert_eq!(next_route_name(&routes), "Output 5");
    routes[1].name = "Projector".into();
    assert_eq!(next_route_name(&routes), "Output 2");
}

/// #813 U1: each route, region and stage edit is one undo step with a name (a region's new
/// bounds are a resize when its size changes, else a move); undo and redo keep the step's name,
/// a coalesced gesture keeps its first edit's, and an unnamed edit has none.
#[test]
fn route_region_and_stage_steps_are_named_through_undo_and_redo() {
    let mut ws = two_route_workspace();
    let mut history = History::new();
    let bounds = |x, width| RegionProperty::Bounds {
        x,
        y: 0,
        width,
        height: 1080,
        blend: None,
    };
    let steps = [
        (
            Command::AddRoute {
                index: 2,
                route: route_n(3),
                regions: Vec::new(),
            },
            StepName::AddRoute,
        ),
        (
            route_prop(
                3,
                RouteProperty::Name {
                    value: "Cyc".into(),
                },
            ),
            StepName::RenameRoute,
        ),
        (
            route_prop(
                3,
                RouteProperty::Size {
                    width: 1280,
                    height: 720,
                },
            ),
            StepName::ResizeRoute,
        ),
        (
            route_prop(3, RouteProperty::Rotation { value: 90 }),
            StepName::RotateRoute,
        ),
        (
            route_prop(
                3,
                RouteProperty::Scaling {
                    value: RouteScaling::Fit,
                },
            ),
            StepName::RouteScaling,
        ),
        (
            route_prop(3, RouteProperty::RearProjection { value: true }),
            StepName::RouteRearProjection,
        ),
        (
            Command::MoveRoute {
                id: route_n(3).id,
                index: 0,
            },
            StepName::MoveRoute,
        ),
        (region_prop(1, 2, bounds(1920, 960)), StepName::ResizeRegion),
        (region_prop(1, 2, bounds(2000, 960)), StepName::MoveRegion),
        (
            region_prop(
                1,
                2,
                RegionProperty::Route {
                    value: Some(route_n(3).id),
                },
            ),
            StepName::RegionRoute,
        ),
        (
            Command::RemoveRegion {
                stage: stage_n(1).id,
                id: region_n(2, None, 0, 1).id,
            },
            StepName::RemoveRegion,
        ),
        (
            Command::RemoveRoute { id: route_n(3).id },
            StepName::RemoveRoute,
        ),
        (
            stage_prop(1, StageProperty::Layer { value: 5 }),
            StepName::StageLayer,
        ),
    ];
    for (command, name) in steps.iter().cloned() {
        assert!(history.execute(&mut ws, command).unwrap());
        assert_eq!(history.undo_name(), Some(name));
        assert_eq!(history.redo_name(), None);
    }
    // Undone one by one, each name moves to redo; redone, back to undo.
    for (_, name) in steps.iter().rev() {
        assert_eq!(history.undo_name(), Some(*name));
        assert!(history.undo(&mut ws).unwrap());
        assert_eq!(history.redo_name(), Some(*name));
    }
    assert_eq!(history.undo_name(), None);
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(history.undo_name(), Some(StepName::AddRoute));
    // A typed gesture is one step under its first edit's name; an unnamed edit has none.
    for name in ["C", "Cy"] {
        history
            .execute_coalescing(
                &mut ws,
                route_prop(3, RouteProperty::Name { value: name.into() }),
                Some("route-name"),
            )
            .unwrap();
    }
    assert_eq!(history.undo_name(), Some(StepName::RenameRoute));
    history
        .execute(
            &mut ws,
            Command::RenameCueList {
                id: list_id(1),
                name: "Act 1".into(),
            },
        )
        .unwrap();
    assert_eq!(history.undo_name(), None);
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(history.undo_name(), Some(StepName::RenameRoute));
    // The route editor's OK: several properties of one route in one transaction.
    let edit = Command::Transaction {
        commands: vec![
            route_prop(
                3,
                RouteProperty::Size {
                    width: 800,
                    height: 600,
                },
            ),
            route_prop(
                3,
                RouteProperty::Scaling {
                    value: RouteScaling::Centre,
                },
            ),
        ],
    };
    history.execute(&mut ws, edit).unwrap();
    assert_eq!(history.undo_name(), Some(StepName::EditRoute));
    let mixed = Command::Transaction {
        commands: vec![
            route_prop(3, RouteProperty::Rotation { value: 180 }),
            route_prop(1, RouteProperty::Rotation { value: 180 }),
        ],
    };
    history.execute(&mut ws, mixed).unwrap();
    assert_eq!(
        history.undo_name(),
        None,
        "two routes' edits have no one name"
    );
}

/// A cue edit is one undo step with a name for the Edit menu; a transaction of several cue
/// edits that mean the same thing keeps it, a mix of kinds has none.
#[test]
fn cue_steps_are_named_through_undo_and_redo() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo), cue(2, CueKind::Memo)]);
    let mut history = History::new();
    let rename = |id, v: &str| Command::SetCueProperty {
        id: cue_id(id),
        property: CueProperty::Name { value: v.into() },
    };
    let steps = [
        (
            Command::AddCue {
                at: Position {
                    list: list_id(1),
                    parent: None,
                    index: 2,
                },
                cue: cue(3, CueKind::Memo),
                auto_number: false,
            },
            StepName::AddCue,
        ),
        (rename(1, "A"), StepName::RenameCue),
        (
            Command::BatchSet {
                ids: vec![cue_id(1), cue_id(2)],
                property: CueProperty::Armed { value: false },
            },
            StepName::EditCue,
        ),
        (
            Command::MoveCue {
                id: cue_id(3),
                index: 0,
            },
            StepName::MoveCue,
        ),
        (
            Command::Transaction {
                commands: vec![
                    Command::RemoveCue { id: cue_id(1) },
                    Command::RemoveCue { id: cue_id(2) },
                ],
            },
            StepName::RemoveCue,
        ),
    ];
    for (command, name) in steps {
        history.execute(&mut ws, command).unwrap();
        assert_eq!(history.undo_name(), Some(name));
    }
    history.undo(&mut ws).unwrap();
    assert_eq!(history.redo_name(), Some(StepName::RemoveCue));
    assert_eq!(history.undo_name(), Some(StepName::MoveCue));
    let mixed = Command::Transaction {
        commands: vec![rename(3, "B"), Command::RemoveCue { id: cue_id(3) }],
    };
    history.execute(&mut ws, mixed).unwrap();
    assert_eq!(
        history.undo_name(),
        None,
        "a rename and a delete have no one name"
    );
}

// ---- Cue lists ----

#[test]
fn cue_lists_can_be_added_renamed_moved_and_removed() {
    let ws = workspace(vec![cue(1, CueKind::Memo)]);
    let added = round_trip(
        &ws,
        Command::AddCueList {
            index: 0,
            id: list_id(2),
            name: "Understudy".into(),
        },
    );
    assert_eq!(added.cue_lists[0].id, list_id(2));
    assert!(added.cue_lists[0].cues.is_empty());
    let renamed = round_trip(
        &ws,
        Command::RenameCueList {
            id: list_id(1),
            name: "Act 1".into(),
        },
    );
    assert_eq!(renamed.cue_lists[0].name, "Act 1");
    // Two lists: move and remove the empty one.
    let two = added;
    let moved = round_trip(
        &two,
        Command::MoveCueList {
            id: list_id(2),
            index: 1,
        },
    );
    assert_eq!(moved.cue_lists[1].id, list_id(2));
    let removed = round_trip(&two, Command::RemoveCueList { id: list_id(2) });
    assert_eq!(removed, ws);
}

/// Regression: removing a list that held cues used to be refused ("still has cues"); it now
/// takes the cues with it, and one undo brings the list and every cue back where they were.
#[test]
fn removing_a_cue_list_with_cues_takes_them_along_and_undo_restores_both() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo), cue(2, CueKind::Memo)]);
    ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "B".into(),
        cues: vec![cue(3, CueKind::Memo)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    let after = round_trip(&ws, Command::RemoveCueList { id: list_id(1) });
    assert_eq!(after.cue_lists.len(), 1);
    assert_eq!(after.cue_lists[0].id, list_id(2));
    // It is one undo step, and the list returns at its own place.
    let mut work = ws.clone();
    let mut history = History::new();
    history
        .execute(&mut work, Command::RemoveCueList { id: list_id(1) })
        .unwrap();
    assert!(history.undo(&mut work).unwrap());
    assert!(!history.can_undo());
    assert_eq!(work.cue_lists[0].cues.len(), 2);
}

#[test]
fn the_last_cue_list_cannot_be_removed() {
    let ws = workspace(vec![cue(1, CueKind::Memo)]);
    assert_eq!(
        refused(&ws, Command::RemoveCueList { id: list_id(1) }),
        CommandError::LastCueList(list_id(1))
    );
}

#[test]
fn bad_cue_list_edits_are_refused() {
    let ws = workspace(vec![]);
    assert!(matches!(
        refused(
            &ws,
            Command::AddCueList {
                index: 0,
                id: list_id(1),
                name: "x".into()
            }
        ),
        CommandError::DuplicateCueListId(_)
    ));
    assert!(matches!(
        refused(
            &ws,
            Command::AddCueList {
                index: 5,
                id: list_id(2),
                name: "x".into()
            }
        ),
        CommandError::IndexOutOfRange { index: 5, len: 1 }
    ));
    for command in [
        Command::RemoveCueList { id: list_id(9) },
        Command::RenameCueList {
            id: list_id(9),
            name: "x".into(),
        },
        Command::MoveCueList {
            id: list_id(9),
            index: 0,
        },
    ] {
        assert!(matches!(
            refused(&ws, command),
            CommandError::CueListNotFound(_)
        ));
    }
    assert!(matches!(
        refused(
            &ws,
            Command::MoveCueList {
                id: list_id(1),
                index: 1
            }
        ),
        CommandError::IndexOutOfRange { index: 1, len: 0 }
    ));
    let mut work = ws.clone();
    let mut history = History::new();
    let same = Command::RenameCueList {
        id: list_id(1),
        name: "Main".into(),
    };
    assert!(!history.execute(&mut work, same).unwrap());
}

fn list_set(property: CueProperty) -> Command {
    Command::SetCueListProperty {
        id: list_id(1),
        property,
    }
}

/// Triggers with F6 as the hotkey and a time of day.
fn list_triggers() -> Triggers {
    let mut triggers = ListSettings::default().triggers;
    triggers.hotkey = Some(plain("f6"));
    triggers.hotkey_enabled = true;
    triggers.wall_clock.enabled = true;
    triggers.wall_clock.hours = 19;
    triggers
}

#[test]
fn a_lists_own_settings_are_set_undone_and_come_back_with_a_removed_list() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    ws.cue_lists.push(CueList {
        id: list_id(2),
        name: "B".into(),
        number: None,
        cues: vec![],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    for property in [
        CueProperty::Notes {
            value: "Fly cues".into(),
            runs: Vec::new(),
        },
        CueProperty::Color {
            value: CueColor::Green,
        },
        CueProperty::Flagged { value: true },
        CueProperty::Armed { value: false },
        CueProperty::AutoLoad { value: true },
        CueProperty::Triggers {
            value: list_triggers(),
        },
        CueProperty::SecondTrigger {
            value: SecondTrigger::Stop,
        },
        CueProperty::SecondTriggerOnRelease { value: true },
        CueProperty::FadeAndStopOthers {
            value: FadeAndStopOthers {
                enabled: true,
                ..Default::default()
            },
        },
        CueProperty::DuckOthers {
            value: DuckOthers {
                enabled: true,
                ..Default::default()
            },
        },
    ] {
        let after = round_trip(&ws, list_set(property));
        assert_ne!(after.cue_lists[0].settings, ws.cue_lists[0].settings);
        ws = after;
    }
    assert!(ws.cue_lists[1].settings.is_default());
    assert_eq!(load_show(&save_show(&ws).unwrap()).unwrap().workspace, ws);
    // The inverse of the removal carries every one of them (`round_trip` undoes it).
    round_trip(&ws, Command::RemoveCueList { id: list_id(1) });
    let again = list_set(CueProperty::Armed { value: false });
    assert!(!History::new().execute(&mut ws, again).unwrap());
}

#[test]
fn a_list_refuses_what_a_cue_refuses_and_what_a_list_has_not() {
    let ws = workspace(vec![]);
    let mut late = list_triggers();
    late.wall_clock.hours = 24;
    refused(&ws, list_set(CueProperty::Triggers { value: late }));
    let long = "x".repeat(MAX_CUE_NOTES_BYTES + 1);
    refused(
        &ws,
        list_set(CueProperty::Notes {
            value: long,
            runs: Vec::new(),
        }),
    );
    for property in [
        CueProperty::PreWait { value: 1.0 },
        CueProperty::Name { value: "x".into() },
        CueProperty::Kind {
            value: CueKind::Memo,
        },
        // Nor has a list a sound or a picture for effects.
        CueProperty::Effects {
            list: Medium::Sound,
            value: Default::default(),
        },
        CueProperty::BlendMode {
            value: BlendMode::Multiply,
        },
    ] {
        assert!(matches!(
            refused(&ws, list_set(property)),
            CommandError::InvalidValue(_)
        ));
    }
    let gone = Command::SetCueListProperty {
        id: list_id(9),
        property: CueProperty::Armed { value: false },
    };
    assert!(matches!(
        refused(&ws, gone),
        CommandError::CueListNotFound(_)
    ));
}

#[test]
fn a_lists_hotkey_is_refused_as_a_workspace_key_naming_the_list() {
    let mut ws = workspace(vec![]);
    ws.cue_lists[0].settings.triggers = list_triggers();
    let (_, reason, message) = refusal(&ws, set_key(TransportKey::Go, Some(plain("f6"))));
    assert_eq!(
        reason,
        HotkeyClash::CueList {
            list: list_id(1),
            name: "Main".into()
        }
    );
    assert!(message.contains("Main"), "{message}");
}

// ---- Transactions mixing everything ----

#[test]
fn one_step_can_change_settings_patches_lists_and_cues_together() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    let before = ws.clone();
    let mut history = History::new();
    let command = Command::Transaction {
        commands: vec![
            Command::AddPatch {
                index: 1,
                patch: patch(2, 8),
            },
            patch_prop(
                2,
                PatchProperty::Name {
                    value: "Sub".into(),
                },
            ),
            Command::AddCueList {
                index: 1,
                id: list_id(2),
                name: "B".into(),
            },
            setting(WorkspaceSetting::OutputMinDb { value: -63.0 }),
            Command::SetCueProperty {
                id: cue_id(1),
                property: CueProperty::Name { value: "x".into() },
            },
        ],
    };
    history.execute(&mut ws, command).unwrap();
    let after = ws.clone();
    assert_eq!(history.undo_len(), 1);
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
    history.redo(&mut ws).unwrap();
    assert_eq!(ws, after);
    // A refused command in the middle undoes the rest.
    let bad = Command::Transaction {
        commands: vec![
            setting(WorkspaceSetting::OutputMinDb { value: -69.0 }),
            Command::RemovePatch {
                id: patch_id(9),
                even_if_used: false,
            },
        ],
    };
    let error = history.execute(&mut ws, bad).unwrap_err();
    assert!(matches!(
        error,
        CommandError::InTransaction { index: 1, .. }
    ));
    assert_eq!(ws, after);
}

// ---- Coalescing ----

fn minimum_limit(db: f64) -> Command {
    setting(WorkspaceSetting::OutputMinDb { value: db - 60.0 })
}

#[test]
fn edits_with_the_same_key_are_one_undo_step() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    for db in [-1.0, -2.0, -3.0, -4.0] {
        assert!(
            history
                .execute_coalescing(&mut ws, minimum_limit(db), Some("drag"))
                .unwrap()
        );
    }
    assert_eq!(ws.settings.output_min_db, -64.0);
    assert_eq!(history.undo_len(), 1);
    // The merged step is still one command: a long drag does not grow the history.
    assert!(matches!(
        history.peek_undo(),
        Some(Command::SetWorkspaceSetting { .. })
    ));
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws.settings.output_min_db, -60.0);
    assert!(!history.can_undo());
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(ws.settings.output_min_db, -64.0);
}

#[test]
fn a_different_key_or_none_starts_a_new_step() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    history
        .execute_coalescing(&mut ws, minimum_limit(-1.0), Some("a"))
        .unwrap();
    history
        .execute_coalescing(&mut ws, minimum_limit(-2.0), Some("b"))
        .unwrap();
    history
        .execute_coalescing(&mut ws, minimum_limit(-3.0), None)
        .unwrap();
    history.execute(&mut ws, minimum_limit(-4.0)).unwrap();
    assert_eq!(history.undo_len(), 4);
    // Without a key, nothing merges, even the same value being dragged.
    history
        .execute_coalescing(&mut ws, minimum_limit(-5.0), Some("c"))
        .unwrap();
    history.execute(&mut ws, minimum_limit(-6.0)).unwrap();
    history
        .execute_coalescing(&mut ws, minimum_limit(-7.0), Some("c"))
        .unwrap();
    assert_eq!(history.undo_len(), 7);
}

#[test]
fn undo_and_redo_end_a_gesture() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    history
        .execute_coalescing(&mut ws, minimum_limit(-1.0), Some("k"))
        .unwrap();
    history
        .execute_coalescing(&mut ws, minimum_limit(-2.0), Some("k"))
        .unwrap();
    history.undo(&mut ws).unwrap();
    history
        .execute_coalescing(&mut ws, minimum_limit(-3.0), Some("k"))
        .unwrap();
    // The undo closed the gesture: the new edit is its own step and clears redo.
    assert_eq!(history.undo_len(), 1);
    assert!(!history.can_redo());
    history.clear();
    history
        .execute_coalescing(&mut ws, minimum_limit(-4.0), Some("k"))
        .unwrap();
    history.undo(&mut ws).unwrap();
    history.redo(&mut ws).unwrap();
    history
        .execute_coalescing(&mut ws, minimum_limit(-5.0), Some("k"))
        .unwrap();
    assert_eq!(history.undo_len(), 2);
}

#[test]
fn clearing_the_history_forgets_an_open_gesture() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    history
        .execute_coalescing(&mut ws, minimum_limit(-1.0), Some("k"))
        .unwrap();
    history.clear();
    history
        .execute_coalescing(&mut ws, minimum_limit(-2.0), Some("k"))
        .unwrap();
    assert_eq!(history.undo_len(), 1);
    history.undo(&mut ws).unwrap();
    // Only the second edit was undone: the history never reached back before the clear.
    assert_eq!(ws.settings.output_min_db, -61.0);
}

#[test]
fn a_no_op_edit_leaves_a_gesture_open() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    history
        .execute_coalescing(&mut ws, minimum_limit(-1.0), Some("k"))
        .unwrap();
    assert!(
        !history
            .execute_coalescing(&mut ws, minimum_limit(-1.0), Some("k"))
            .unwrap()
    );
    history
        .execute_coalescing(&mut ws, minimum_limit(-2.0), Some("k"))
        .unwrap();
    assert_eq!(history.undo_len(), 1);
}

#[test]
fn a_refused_edit_changes_neither_the_workspace_nor_the_gesture() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    history
        .execute_coalescing(&mut ws, minimum_limit(-1.0), Some("k"))
        .unwrap();
    assert!(
        history
            .execute_coalescing(&mut ws, minimum_limit(99.0), Some("k"))
            .is_err()
    );
    assert_eq!(ws.settings.output_min_db, -61.0);
    history
        .execute_coalescing(&mut ws, minimum_limit(-2.0), Some("k"))
        .unwrap();
    assert_eq!(history.undo_len(), 1);
}

#[test]
fn a_gesture_over_different_values_chains_and_undoes_in_reverse() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    let before = ws.clone();
    let mut history = History::new();
    let commands = [
        minimum_limit(-1.0),
        patch_prop(1, PatchProperty::MasterDb { value: -2.0 }),
        Command::SetCueProperty {
            id: cue_id(1),
            property: CueProperty::Name { value: "n".into() },
        },
        minimum_limit(-3.0),
        patch_prop(1, PatchProperty::MasterDb { value: -4.0 }),
        patch_prop(1, PatchProperty::MasterDb { value: -5.0 }),
    ];
    for command in commands {
        history
            .execute_coalescing(&mut ws, command, Some("multi"))
            .unwrap();
    }
    let after = ws.clone();
    assert_eq!(history.undo_len(), 1);
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(ws, after);
}

#[test]
fn a_cue_level_drag_coalesces_into_one_step() {
    let mut ws = workspace(vec![cue(1, audio())]);
    let before = ws.clone();
    let mut history = History::new();
    for db in [-1.0, -2.0, -3.0] {
        let mut kind = audio();
        if let CueKind::Audio { levels, .. } = &mut kind {
            levels.master_db = db;
        }
        history
            .execute_coalescing(
                &mut ws,
                Command::SetCueProperty {
                    id: cue_id(1),
                    property: CueProperty::Kind { value: kind },
                },
                Some("fader:1"),
            )
            .unwrap();
    }
    assert_eq!(history.undo_len(), 1);
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
}

#[test]
fn moves_in_one_gesture_undo_to_where_the_cue_started() {
    let cues = (1..=5).map(|n| cue(n, CueKind::Memo)).collect();
    let mut ws = workspace(cues);
    let before = ws.clone();
    let mut history = History::new();
    for index in [1, 2, 4, 3] {
        history
            .execute_coalescing(
                &mut ws,
                Command::MoveCue {
                    id: cue_id(1),
                    index,
                },
                Some("drag"),
            )
            .unwrap();
    }
    assert_eq!(history.undo_len(), 1);
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
}

#[test]
fn an_edit_of_another_cue_in_the_gesture_is_not_collapsed() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo), cue(2, CueKind::Memo)]);
    let before = ws.clone();
    let mut history = History::new();
    let name = |id, v: &str| Command::SetCueProperty {
        id: cue_id(id),
        property: CueProperty::Name { value: v.into() },
    };
    for command in [name(1, "a"), name(2, "b"), name(1, "c")] {
        history
            .execute_coalescing(&mut ws, command, Some("k"))
            .unwrap();
    }
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before, "both cues are back, not just the last one");
}

// ---- model_changed ----

fn mirror_step(ws: &mut Workspace, mirror: &mut Workspace, history: &mut History, c: Command) {
    let footprint = c.footprint();
    assert!(history.execute(ws, c).unwrap());
    let (upserts, deletes) = model_changes(ws, &footprint);
    mirror.apply_changes(&upserts, &deletes).unwrap();
    assert_eq!(mirror, ws);
}

fn mirror_undo_redo(ws: &mut Workspace, mirror: &mut Workspace, history: &mut History, undo: bool) {
    let footprint = if undo {
        history.peek_undo()
    } else {
        history.peek_redo()
    }
    .unwrap()
    .footprint();
    if undo {
        history.undo(ws).unwrap();
    } else {
        history.redo(ws).unwrap();
    }
    let (upserts, deletes) = model_changes(ws, &footprint);
    mirror.apply_changes(&upserts, &deletes).unwrap();
    assert_eq!(mirror, ws);
}

#[test]
fn a_client_following_model_changed_holds_the_workspace_after_model_edits() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    ws.patches.push(patch(2, 2));
    ws.patches.push(patch(3, 2));
    ws.network_patches.push(net(2));
    let (mut mirror, mut history) = (ws.clone(), History::new());
    let commands = vec![
        minimum_limit(-3.0),
        add_pass(0, "4821", rights(true, true, false)),
        Command::AddPatch {
            index: 0,
            patch: patch(4, 4),
        },
        Command::MovePatch {
            id: patch_id(4),
            index: 3,
        },
        Command::MovePatch {
            id: patch_id(1),
            index: 2,
        },
        patch_prop(2, PatchProperty::Name { value: "Z".into() }),
        Command::RemovePatch {
            id: patch_id(3),
            even_if_used: false,
        },
        Command::AddNetworkPatch {
            index: 0,
            patch: net(3),
        },
        Command::MoveNetworkPatch {
            id: net_id(1),
            index: 2,
        },
        Command::SetNetworkPatchProperty {
            id: net_id(2),
            property: NetworkPatchProperty::Port { value: 1 },
        },
        Command::RemoveNetworkPatch {
            id: net_id(3),
            even_if_used: false,
        },
        Command::AddCueList {
            index: 0,
            id: list_id(2),
            name: "B".into(),
        },
        Command::AddCueList {
            index: 2,
            id: list_id(3),
            name: "C".into(),
        },
        Command::MoveCueList {
            id: list_id(3),
            index: 0,
        },
        Command::RenameCueList {
            id: list_id(2),
            name: "BB".into(),
        },
        Command::ReparentCue {
            id: cue_id(1),
            to: Position {
                list: list_id(2),
                parent: None,
                index: 0,
            },
        },
        Command::RemoveCueList { id: list_id(1) },
    ];
    for command in commands {
        mirror_step(&mut ws, &mut mirror, &mut history, command);
    }
    while history.can_undo() {
        mirror_undo_redo(&mut ws, &mut mirror, &mut history, true);
    }
    while history.can_redo() {
        mirror_undo_redo(&mut ws, &mut mirror, &mut history, false);
    }
}

#[test]
fn model_changed_for_model_edits_names_just_what_changed() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    ws.patches.push(patch(2, 2));
    let mut history = History::new();
    let sent = |ws: &Workspace, c: &Command| model_changes(ws, &c.footprint());

    let c = minimum_limit(-3.0);
    history.execute(&mut ws, c.clone()).unwrap();
    let (upserts, deletes) = sent(&ws, &c);
    assert!(deletes.is_empty());
    assert!(
        matches!(upserts.as_slice(), [Upsert::Settings { settings, .. }] if settings.output_min_db == -63.0)
    );

    let c = patch_prop(
        2,
        PatchProperty::Name {
            value: "Sub".into(),
        },
    );
    history.execute(&mut ws, c.clone()).unwrap();
    let (upserts, deletes) = sent(&ws, &c);
    assert!(deletes.is_empty());
    assert!(matches!(
        upserts.as_slice(),
        [Upsert::Patch { index: 1, patch }] if patch.name == "Sub"
    ));

    let c = Command::RemovePatch {
        id: patch_id(2),
        even_if_used: false,
    };
    history.execute(&mut ws, c.clone()).unwrap();
    // The settings too: an audition output may have named the patch.
    let (upserts, deletes) = sent(&ws, &c);
    assert!(matches!(upserts.as_slice(), [Upsert::Settings { .. }]));
    assert_eq!(deletes, vec![Delete::Patch { id: patch_id(2) }]);

    let c = Command::RenameCueList {
        id: list_id(1),
        name: "Z".into(),
    };
    history.execute(&mut ws, c.clone()).unwrap();
    assert_eq!(
        sent(&ws, &c),
        (
            vec![Upsert::CueList {
                id: list_id(1),
                name: "Z".into(),
                number: None,
                index: 0,
                timecode: Default::default(),
                cart: None,
                settings: Default::default(),
            }],
            vec![]
        )
    );
}

#[test]
fn moving_a_cue_list_keeps_its_cues_on_the_client() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo), cue(2, CueKind::Memo)]);
    let (mut mirror, mut history) = (ws.clone(), History::new());
    mirror_step(
        &mut ws,
        &mut mirror,
        &mut history,
        Command::AddCueList {
            index: 1,
            id: list_id(2),
            name: "B".into(),
        },
    );
    mirror_step(
        &mut ws,
        &mut mirror,
        &mut history,
        Command::MoveCueList {
            id: list_id(2),
            index: 0,
        },
    );
    assert_eq!(mirror.cue_lists[1].cues.len(), 2);
}

#[test]
fn footprints_say_when_an_edit_is_more_than_cues() {
    let cue_edit = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Armed { value: false },
    };
    assert!(!cue_edit.footprint().is_model_wide());
    for command in [
        minimum_limit(-1.0),
        Command::RemovePatch {
            id: patch_id(1),
            even_if_used: false,
        },
        Command::MoveNetworkPatch {
            id: net_id(1),
            index: 0,
        },
        Command::RemoveCueList { id: list_id(1) },
        Command::Transaction {
            commands: vec![cue_edit.clone(), minimum_limit(-1.0)],
        },
    ] {
        let footprint = command.footprint();
        assert!(footprint.is_model_wide(), "{command:?}");
        assert!(!footprint.is_empty());
    }
    assert!(
        Command::Transaction { commands: vec![] }
            .footprint()
            .is_empty()
    );
}

// ---- Review fixes ----

fn with_bad_hotkey() -> Workspace {
    let mut ws = workspace(vec![]);
    ws.settings.hotkeys.go = Some(Hotkey {
        key: "Space".into(),
        modifiers: Modifiers::default(),
    });
    ws
}

#[test]
fn a_warning_the_show_was_loaded_with_does_not_block_settings_or_undo() {
    let mut ws = with_bad_hotkey();
    let mut history = History::new();
    // (a) Another setting is not held up by it.
    assert!(history.execute(&mut ws, minimum_limit(-3.0)).unwrap());
    // (b) Fixing the key and undoing the fix are both accepted.
    let fix = setting(WorkspaceSetting::Hotkey {
        key: TransportKey::Go,
        value: Some(Hotkey {
            key: "space".into(),
            modifiers: Modifiers::default(),
        }),
    });
    assert!(history.execute(&mut ws, fix).unwrap());
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws.settings.hotkeys.go.as_ref().unwrap().key, "Space");
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws.settings.output_min_db, -60.0);
    assert!(history.redo(&mut ws).unwrap());
    assert!(history.redo(&mut ws).unwrap());
    assert_eq!(ws.settings.hotkeys.go.as_ref().unwrap().key, "space");
    // What the edit itself introduces is still refused, next to the old warning.
    let error = refused(
        &with_bad_hotkey(),
        setting(WorkspaceSetting::PanicDuration { value: 99.0 }),
    );
    assert!(matches!(error, CommandError::InvalidModel(_)));
    let error = refused(
        &with_bad_hotkey(),
        setting(WorkspaceSetting::OutputMinDb {
            value: -180.0 - 5.0,
        }),
    );
    assert!(matches!(error, CommandError::InvalidModel(_)));
}

#[test]
fn port_zero_is_refused() {
    let ws = workspace(vec![]);
    assert!(matches!(
        refused(
            &ws,
            Command::SetNetworkPatchProperty {
                id: net_id(1),
                property: NetworkPatchProperty::Port { value: 0 }
            }
        ),
        CommandError::InvalidValue(_)
    ));
    let mut zero = net(2);
    zero.port = 0;
    assert!(matches!(
        refused(
            &ws,
            Command::AddNetworkPatch {
                index: 0,
                patch: zero
            }
        ),
        CommandError::InvalidValue(_)
    ));
    round_trip(
        &ws,
        Command::SetNetworkPatchProperty {
            id: net_id(1),
            property: NetworkPatchProperty::Port { value: 65535 },
        },
    );
}

/// A multi-cue level drag: one `Kind` per selected cue, at every event.
fn drag(cues: u128, step: u32) -> Command {
    Command::Transaction {
        commands: (1..=cues)
            .map(|n| {
                let mut kind = audio();
                if let CueKind::Audio { levels, .. } = &mut kind {
                    levels.master_db = -f64::from(step % 50);
                }
                Command::SetCueProperty {
                    id: cue_id(n),
                    property: CueProperty::Kind { value: kind },
                }
            })
            .collect(),
    }
}

#[test]
fn a_multi_cue_gesture_stays_one_command_per_cue() {
    let mut ws = workspace((1..=40).map(|n| cue(n, audio())).collect());
    let before = ws.clone();
    let mut history = History::new();
    for step in 1..=600 {
        history
            .execute_coalescing(&mut ws, drag(40, step), Some("drag"))
            .unwrap();
    }
    assert_eq!(history.undo_len(), 1);
    let Some(Command::Transaction { commands }) = history.peek_undo() else {
        panic!("not a transaction");
    };
    assert_eq!(commands.len(), 40);
    let after = ws.clone();
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
    history.redo(&mut ws).unwrap();
    assert_eq!(ws, after);
}

#[test]
fn a_gesture_that_adds_new_slots_midway_keeps_every_slot_once() {
    let mut ws = workspace((1..=3).map(|n| cue(n, CueKind::Memo)).collect());
    let before = ws.clone();
    let mut history = History::new();
    let name = |id, v: &str| Command::SetCueProperty {
        id: cue_id(id),
        property: CueProperty::Name { value: v.into() },
    };
    let steps = [
        Command::Transaction {
            commands: vec![name(1, "a"), name(2, "a")],
        },
        Command::Transaction {
            commands: vec![name(2, "b"), name(3, "b")],
        },
        Command::Transaction {
            commands: vec![name(1, "c"), name(3, "c"), minimum_limit(-1.0)],
        },
    ];
    for step in steps {
        history
            .execute_coalescing(&mut ws, step, Some("k"))
            .unwrap();
    }
    let Some(Command::Transaction { commands }) = history.peek_undo() else {
        panic!("not a transaction");
    };
    assert_eq!(commands.len(), 4);
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
}

#[test]
fn a_merged_step_touching_several_lists_keeps_a_client_in_order() {
    // Add L3, remove L1, add L1 again at the end: one gesture. Undoing and redoing it touches
    // L1 and L3, and upserting only those two would leave a client with [L3, L2, L1].
    let mut ws = workspace(vec![]);
    ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "Second".into(),
        cues: vec![],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    let (mut mirror, mut history) = (ws.clone(), History::new());
    let steps = [
        Command::AddCueList {
            index: 2,
            id: list_id(3),
            name: "C".into(),
        },
        Command::RemoveCueList { id: list_id(1) },
        Command::AddCueList {
            index: 2,
            id: list_id(1),
            name: "Main".into(),
        },
    ];
    for step in steps {
        let footprint = step.footprint();
        history
            .execute_coalescing(&mut ws, step, Some("g"))
            .unwrap();
        let (upserts, deletes) = model_changes(&ws, &footprint);
        mirror.apply_changes(&upserts, &deletes).unwrap();
        assert_eq!(mirror, ws);
    }
    assert_eq!(history.undo_len(), 1);
    mirror_undo_redo(&mut ws, &mut mirror, &mut history, true);
    mirror_undo_redo(&mut ws, &mut mirror, &mut history, false);
    assert_eq!(
        mirror.cue_lists.iter().map(|l| l.id).collect::<Vec<_>>(),
        vec![list_id(2), list_id(3), list_id(1)]
    );
}

#[test]
fn a_new_invalid_transport_hotkey_is_refused_but_an_undo_may_restore_one() {
    for key in ["Not A Key", "Space", ""] {
        let error = refused(
            &workspace(vec![]),
            setting(WorkspaceSetting::Hotkey {
                key: TransportKey::Go,
                value: Some(Hotkey {
                    key: key.into(),
                    modifiers: Modifiers::default(),
                }),
            }),
        );
        assert!(matches!(error, CommandError::InvalidModel(_)), "{key:?}");
    }
    // (b) of the settings case again: undo restores the bad loaded key.
    let mut ws = with_bad_hotkey();
    let mut history = History::new();
    let fix = setting(WorkspaceSetting::Hotkey {
        key: TransportKey::Go,
        value: Some(Hotkey {
            key: "space".into(),
            modifiers: Modifiers::default(),
        }),
    });
    history.execute(&mut ws, fix).unwrap();
    assert!(history.undo(&mut ws).unwrap());
    assert!(history.redo(&mut ws).unwrap());
}

#[test]
fn undo_is_not_stuck_on_a_cue_trigger_warning_the_show_was_loaded_with() {
    let hotkey = |key: &str| Triggers {
        midi: Default::default(),
        hotkey: Some(Hotkey {
            key: key.into(),
            modifiers: Modifiers::default(),
        }),
        hotkey_enabled: true,
        wall_clock: Default::default(),
        timecode: Default::default(),
    };
    let mut loaded = cue(1, CueKind::Memo);
    loaded.triggers = hotkey("Space");
    let mut ws = workspace(vec![loaded]);
    let before = ws.clone();
    let mut history = History::new();
    let set = |t: Triggers| Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Triggers { value: t },
    };
    history.execute(&mut ws, set(hotkey("space"))).unwrap();
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
    assert!(history.redo(&mut ws).unwrap());
    // Setting a new bad name is still refused.
    assert!(history.execute(&mut ws, set(hotkey("Bad Key"))).is_err());
}

fn order(ws: &Workspace) -> Vec<CueId> {
    ws.cue_lists[0].cues.iter().map(|c| c.id).collect()
}

#[test]
fn a_multi_move_step_after_a_single_move_undoes_to_the_start() {
    let mut ws = workspace((1..=5).map(|n| cue(n, CueKind::Memo)).collect());
    let before = ws.clone();
    let mut history = History::new();
    let mv = |id, index| Command::MoveCue {
        id: cue_id(id),
        index,
    };
    let steps = [
        mv(3, 0),
        Command::Transaction {
            commands: vec![mv(4, 0), mv(3, 4)],
        },
    ];
    for step in steps {
        history
            .execute_coalescing(&mut ws, step, Some("g"))
            .unwrap();
    }
    history.undo(&mut ws).unwrap();
    assert_eq!(order(&ws), order(&before));
    assert_eq!(ws, before);
}

#[test]
fn a_kind_a_later_command_of_the_same_step_needs_is_not_dropped() {
    let mut start = cue(1, CueKind::Memo);
    start.kind = CueKind::Start {
        target: Some(cue_id(10)),
    };
    let mut ws = workspace(vec![start, cue(10, CueKind::Memo), cue(11, CueKind::Memo)]);
    let before = ws.clone();
    let mut history = History::new();
    let kind = |k: CueKind| Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Kind { value: k },
    };
    let target = |t: u128| Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Target {
            value: Some(cue_id(t)),
        },
    };
    let steps = [
        kind(CueKind::Start {
            target: Some(cue_id(11)),
        }),
        Command::Transaction {
            commands: vec![target(12), kind(CueKind::Memo)],
        },
    ];
    for step in steps {
        history
            .execute_coalescing(&mut ws, step, Some("g"))
            .unwrap();
    }
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
}

#[test]
fn a_kind_a_coalesced_media_set_needs_is_not_dropped() {
    // A Media set applies only to Audio cues, so the merged step must keep the Kind that made
    // the cue Audio again before it, or undo is refused as not applicable.
    let mut ws = workspace(vec![audio_on(1, 1)]);
    let before = ws.clone();
    let mut history = History::new();
    let kind = |k: CueKind| Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Kind { value: k },
    };
    let audio = audio_on(1, 1).kind;
    let steps = [
        kind(CueKind::Memo),
        kind(audio),
        Command::SetCueProperty {
            id: cue_id(1),
            property: CueProperty::Media {
                value: Some(MediaRef::new("b.wav")),
            },
        },
        kind(CueKind::Memo),
    ];
    for step in steps {
        history
            .execute_coalescing(&mut ws, step, Some("g"))
            .unwrap();
    }
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws, before);
}

#[test]
fn a_ganged_drag_stays_bounded() {
    let mut ws = workspace(vec![]);
    let before = ws.clone();
    let mut history = History::new();
    for event in 0..20_000u32 {
        let db = -f64::from(event % 60);
        let step = Command::Transaction {
            commands: vec![
                patch_prop(
                    1,
                    PatchProperty::OutputLevel {
                        output: 0,
                        value: db,
                    },
                ),
                patch_prop(
                    1,
                    PatchProperty::OutputLevel {
                        output: 1,
                        value: db,
                    },
                ),
            ],
        };
        history
            .execute_coalescing(&mut ws, step, Some("gang"))
            .unwrap();
    }
    let Some(Command::Transaction { commands }) = history.peek_undo() else {
        panic!("not a transaction");
    };
    assert!(commands.len() <= 2, "{}", commands.len());
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, before);
    // Two settings at once, too.
    let mut history = History::new();
    for event in 0..1000u32 {
        let step = Command::Transaction {
            commands: vec![
                minimum_limit(-f64::from(event % 50)),
                setting(WorkspaceSetting::PanicDuration {
                    value: f64::from(event % 50) / 10.0,
                }),
            ],
        };
        history
            .execute_coalescing(&mut ws, step, Some("two"))
            .unwrap();
    }
    assert!(
        matches!(history.peek_undo(), Some(Command::Transaction { commands }) if commands.len() <= 2)
    );
}

#[test]
fn a_hotkey_being_set_is_judged_on_its_own_value() {
    // The loaded show already has a bad key on Go; setting Go to another bad one is refused,
    // while an unrelated setting still is not held up by it.
    let ws = with_bad_hotkey();
    for key in ["Space", "Other Bad"] {
        let error = refused(
            &ws,
            setting(WorkspaceSetting::Hotkey {
                key: TransportKey::Go,
                value: Some(Hotkey {
                    key: key.into(),
                    modifiers: Modifiers::default(),
                }),
            }),
        );
        assert!(matches!(error, CommandError::InvalidModel(_)), "{key}");
    }
    let mut work = ws.clone();
    assert!(
        History::new()
            .execute(&mut work, minimum_limit(-3.0))
            .unwrap()
    );
}

// ---- Volume limits (PB-11) ----

fn prepared(ws: &Workspace, command: Command) -> Command {
    command
        .prepare(
            ws,
            &MediaPaths {
                show_dir: None,
                style: PathStyle::Posix,
            },
            &mut || cue_id(9999),
        )
        .unwrap()
}

fn audio_at(n: u128, master: f64, output: f64) -> Cue {
    let mut c = cue(n, audio());
    if let CueKind::Audio { levels, .. } = &mut c.kind {
        levels.master_db = master;
        levels.outputs[0].db = output;
    }
    c
}

/// Audio cue 1 at +6 (output 1 at +3), a Fade cue 2 aimed at it to +6, a Fade cue 4 aimed at a
/// group to +6 (a change in dB), and patch 1 with its main and first output at +6.
fn loud_show() -> Workspace {
    let mut fade_to_6 = fade(1);
    if let CueKind::Fade { levels, .. } = &mut fade_to_6 {
        levels.master_db = Some(6.0);
    }
    let mut fade_group = fade(5);
    if let CueKind::Fade { levels, .. } = &mut fade_group {
        levels.master_db = Some(6.0);
    }
    let mut ws = workspace(vec![
        audio_at(1, 6.0, 3.0),
        cue(2, fade_to_6),
        cue(5, group(vec![audio_at(6, -3.0, -3.0)])),
        cue(4, fade_group),
    ]);
    ws.patches[0].master_db = 6.0;
    ws.patches[0].outputs[0].level_db = 6.0;
    ws
}

fn audio_levels(ws: &Workspace, n: u128) -> (f64, f64) {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Audio { levels, .. } => (levels.master_db, levels.outputs[0].db),
        other => panic!("{other:?}"),
    }
}

fn fade_master(ws: &Workspace, n: u128) -> Option<f64> {
    match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Fade { levels, .. } => levels.master_db,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_limit_outside_its_range_is_refused_and_one_inside_is_taken() {
    let ws = workspace(vec![]);
    for bad in [
        WorkspaceSetting::OutputMaxDb { value: -30.5 },
        WorkspaceSetting::OutputMaxDb { value: 12.5 },
        WorkspaceSetting::OutputMaxDb { value: f64::NAN },
        WorkspaceSetting::OutputMinDb { value: -39.5 },
        WorkspaceSetting::OutputMinDb { value: -180.5 },
        WorkspaceSetting::OutputMinDb { value: f64::NAN },
    ] {
        let error = refused(&ws, prepared(&ws, setting(bad.clone())));
        assert!(matches!(error, CommandError::InvalidModel(_)), "{bad:?}");
    }
    for good in [
        WorkspaceSetting::OutputMaxDb { value: -30.0 },
        WorkspaceSetting::OutputMaxDb { value: 11.0 },
        WorkspaceSetting::OutputMinDb { value: -40.0 },
        WorkspaceSetting::OutputMinDb { value: -180.0 },
    ] {
        round_trip(&ws, prepared(&ws, setting(good)));
    }
}

#[test]
fn lowering_the_maximum_puts_every_level_within_it_in_one_undoable_step() {
    let ws = loud_show();
    let after = round_trip(
        &ws,
        prepared(&ws, setting(WorkspaceSetting::OutputMaxDb { value: 0.0 })),
    );
    assert_eq!(after.settings.output_max_db, 0.0);
    assert_eq!(audio_levels(&after, 1), (0.0, 0.0));
    assert_eq!(
        fade_master(&after, 2),
        Some(0.0),
        "a Fade aimed above 0 ends at 0"
    );
    assert_eq!(after.patches[0].master_db, 0.0);
    assert_eq!(after.patches[0].outputs[0].level_db, 0.0);
    assert_eq!(
        audio_levels(&after, 6),
        (-3.0, -3.0),
        "levels below it stay"
    );
    assert_eq!(
        fade_master(&after, 4),
        Some(6.0),
        "a Fade aimed at a group holds a change in dB, which the maximum does not limit"
    );
}

#[test]
fn a_maximum_change_inside_a_transaction_brings_levels_down_in_the_same_step() {
    let ws = loud_show();
    let command = Command::Transaction {
        commands: vec![setting(WorkspaceSetting::OutputMaxDb { value: -3.0 })],
    };
    let after = round_trip(&ws, prepared(&ws, command));
    assert_eq!(audio_levels(&after, 1), (-3.0, -3.0));
}

#[test]
fn a_maximum_that_skips_the_levels_is_refused() {
    // Only `prepare` brings the levels down; an edit that did not go through it is refused, so
    // the workspace never holds a level above its own maximum.
    let ws = loud_show();
    let error = refused(&ws, setting(WorkspaceSetting::OutputMaxDb { value: 0.0 }));
    assert!(matches!(error, CommandError::InvalidValue(_)), "{error}");
}

#[test]
fn raising_the_minimum_makes_the_levels_at_or_below_it_silent() {
    let mut ws = workspace(vec![audio_at(1, -50.0, -41.0), audio_at(2, -39.0, 0.0)]);
    ws.patches[0].outputs[1].level_db = -45.0;
    let after = round_trip(
        &ws,
        prepared(&ws, setting(WorkspaceSetting::OutputMinDb { value: -40.0 })),
    );
    assert_eq!(audio_levels(&after, 1), (SILENCE_DB, SILENCE_DB));
    assert_eq!(audio_levels(&after, 2), (-39.0, 0.0), "above it stays");
    assert_eq!(after.patches[0].outputs[1].level_db, SILENCE_DB);
}

#[test]
fn a_pasted_cue_is_put_within_the_limits_and_a_fade_only_unless_aimed_at_a_group() {
    let mut ws = workspace(vec![cue(5, group(vec![]))]);
    ws.settings.output_max_db = -2.0;
    ws.patches[0].master_db = -2.0;
    ws.patches[0]
        .outputs
        .iter_mut()
        .for_each(|o| o.level_db = -2.0);
    let mut history = History::new();
    let at_six = |target: u128| {
        let mut kind = fade(target);
        if let CueKind::Fade { levels, .. } = &mut kind {
            levels.master_db = Some(6.0);
        }
        kind
    };
    let paste = Command::Paste {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cues: vec![
            audio_at(7, 12.0, 12.0),
            cue(8, at_six(7)),
            cue(9, at_six(5)),
            // Aimed at a group pasted with it.
            cue(10, group(vec![audio_at(11, -3.0, -3.0)])),
            cue(12, at_six(10)),
        ],
    };
    history.execute(&mut ws, paste).unwrap();
    assert_eq!(audio_levels(&ws, 7), (-2.0, -2.0));
    assert_eq!(fade_master(&ws, 8), Some(-2.0), "aimed at an Audio cue");
    assert_eq!(fade_master(&ws, 9), Some(6.0), "aimed at a Group");
    assert_eq!(fade_master(&ws, 12), Some(6.0), "aimed at a pasted Group");
}

/// QLab's manual asks for a minimum of -180 dB for some workspaces: a level from there up to our
/// silence (-120 dB) is silence, not refused.
#[test]
fn a_level_between_a_low_minimum_and_silence_is_silence() {
    let mut ws = workspace(vec![audio_at(1, 0.0, 0.0)]);
    ws.settings.output_min_db = -180.0;
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            patch_prop(1, PatchProperty::MasterDb { value: -150.0 }),
        )
        .unwrap();
    assert_eq!(ws.patches[0].master_db, SILENCE_DB);
    let mut quiet = audio_at(1, -150.0, -119.0).kind;
    if let CueKind::Audio { levels, .. } = &mut quiet {
        levels.master_db = -180.0;
    }
    history
        .execute(
            &mut ws,
            Command::SetCueProperty {
                id: cue_id(1),
                property: CueProperty::Kind { value: quiet },
            },
        )
        .unwrap();
    assert_eq!(audio_levels(&ws, 1), (SILENCE_DB, -119.0));
    // Below the minimum as well as silence is not a level.
    let error = refused(
        &ws,
        patch_prop(1, PatchProperty::MasterDb { value: -181.0 }),
    );
    assert!(matches!(error, CommandError::InvalidModel(_)), "{error:?}");
}

/// An edit of something else leaves every level as it is: the file's are within the limits once
/// loaded, so a rename or a mute has nothing to silence.
#[test]
fn an_unrelated_edit_of_a_loaded_show_silences_nothing() {
    let mut doc = workspace(vec![audio_at(1, -70.0, -70.0)]);
    doc.settings.output_min_db = -80.0;
    doc.patches[0].master_db = -70.0;
    let text = openlab_core::save_show(&doc).unwrap();
    let mut ws = openlab_core::load_show(
        &text.replace("\"output_min_db\": -80.0", "\"output_min_db\": -60.0"),
    )
    .unwrap()
    .workspace;
    assert_eq!(
        ws.patches[0].master_db, SILENCE_DB,
        "silence from the start"
    );
    assert_eq!(audio_levels(&ws, 1), (SILENCE_DB, SILENCE_DB));
    // With the minimum lowered again, -70 is a level and stays one through other edits.
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            setting(WorkspaceSetting::OutputMinDb { value: -80.0 }),
        )
        .unwrap();
    history
        .execute(
            &mut ws,
            patch_prop(1, PatchProperty::MasterDb { value: -70.0 }),
        )
        .unwrap();
    history
        .execute(
            &mut ws,
            patch_prop(
                1,
                PatchProperty::Name {
                    value: "Renamed".into(),
                },
            ),
        )
        .unwrap();
    assert_eq!(ws.patches[0].master_db, -70.0);
}

#[test]
fn a_level_set_beyond_the_limits_is_put_at_them_on_every_path() {
    let mut ws = workspace(vec![audio_at(1, 0.0, 0.0)]);
    ws.settings.output_max_db = -2.0;
    ws.settings.output_min_db = -40.0;
    ws.patches[0].master_db = -2.0;
    ws.patches[0].outputs[0].level_db = -2.0;
    ws.patches[0].outputs[1].level_db = -2.0;
    // The cue is loaded at 0 dB inside a workspace whose maximum is -2: load would clamp it.
    ws.cue_lists[0].cues.clear();
    ws.cue_lists[0].cues.push(audio_at(1, -2.0, -2.0));

    // A cue's own levels (the inspector, a peer, OSC).
    let mut loud = audio_at(1, 12.0, -40.0).kind;
    if let CueKind::Audio { levels, .. } = &mut loud {
        levels.crosspoints.push(Crosspoint {
            input: 0,
            output: 0,
            db: 5.0,
            mute: false,
        });
    }
    let set = Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Kind { value: loud },
    };
    let mut work = ws.clone();
    let mut history = History::new();
    history.execute(&mut work, set).unwrap();
    assert_eq!(
        audio_levels(&work, 1),
        (-2.0, SILENCE_DB),
        "at the maximum; at the minimum is -inf"
    );
    match &work.find_cue(cue_id(1)).unwrap().kind {
        CueKind::Audio { levels, .. } => assert_eq!(levels.crosspoints[0].db, -2.0),
        other => panic!("{other:?}"),
    }
    history.undo(&mut work).unwrap();
    assert_eq!(work, ws, "undo restores exactly");

    // A new cue, and a pasted one.
    let new = Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cue: audio_at(7, 12.0, 12.0),
        auto_number: false,
    };
    history.execute(&mut work, new).unwrap();
    assert_eq!(audio_levels(&work, 7), (-2.0, -2.0));

    // The patch's main and output faders (the patch editor, a peer).
    history
        .execute(
            &mut work,
            patch_prop(1, PatchProperty::MasterDb { value: 12.0 }),
        )
        .unwrap();
    history
        .execute(
            &mut work,
            patch_prop(
                1,
                PatchProperty::OutputLevel {
                    output: 1,
                    value: 6.0,
                },
            ),
        )
        .unwrap();
    history
        .execute(
            &mut work,
            patch_prop(
                1,
                PatchProperty::OutputLevel {
                    output: 0,
                    value: -45.0,
                },
            ),
        )
        .unwrap();
    assert_eq!(work.patches[0].master_db, -2.0);
    assert_eq!(work.patches[0].outputs[1].level_db, -2.0);
    assert_eq!(work.patches[0].outputs[0].level_db, SILENCE_DB);

    // A new patch.
    let mut patch = patch(2, 2);
    patch.master_db = 12.0;
    history
        .execute(&mut work, Command::AddPatch { index: 1, patch })
        .unwrap();
    assert_eq!(work.patches[1].master_db, -2.0);
    // More outputs start at 0 dB, which is above the maximum: they start at it.
    history
        .execute(
            &mut work,
            patch_prop(2, PatchProperty::ChannelCount { value: 4 }),
        )
        .unwrap();
    assert_eq!(work.patches[1].outputs[3].level_db, -2.0);
    assert!(
        validate(&work)
            .iter()
            .all(|i| i.severity != Severity::Error)
    );
}

/// VID-09 "Manual blend widths" and "Blend curve": a region's blends, the stage's gamma and its
/// mask are each one exact undo step; a width wider than the region, a gamma out of range and a
/// mask path that cannot be one are refused with the old value kept, on the command path any
/// client (the app, OSC, a transaction) takes.
#[test]
fn blends_gamma_and_masks_are_undo_steps_and_bad_values_are_refused() {
    let ws = two_route_workspace();
    let manual = EdgeBlend {
        auto: false,
        top: 0,
        left: 0,
        right: 200,
        bottom: 0,
    };
    let after = round_trip(
        &ws,
        region_prop(1, 1, RegionProperty::Blend { value: manual }),
    );
    assert_eq!(after.stages[0].regions[0].blend, manual);
    let region_width = ws.stages[0].regions[0].width;
    for bad in [
        EdgeBlend {
            right: region_width + 1,
            ..manual
        },
        EdgeBlend {
            top: 1081,
            ..manual
        },
    ] {
        refused(&ws, region_prop(1, 1, RegionProperty::Blend { value: bad }));
        // A region added with it is refused too, so no stage holds a blend its later edits fail.
        let mut wide = ws.stages[0].regions[0].clone();
        wide.id = RegionId(uuid::Uuid::from_u128(0xb1e));
        wide.blend = bad;
        let add = Command::AddRegion {
            stage: ws.stages[0].id,
            index: 0,
            region: wide.clone(),
        };
        assert!(matches!(refused(&ws, add), CommandError::InvalidValue(_)));
        wide.blend = manual;
        round_trip(
            &ws,
            Command::AddRegion {
                stage: ws.stages[0].id,
                index: 0,
                region: wide,
            },
        );
    }
    let gamma = round_trip(
        &ws,
        stage_prop(
            1,
            StageProperty::BlendGamma {
                value: BlendGamma(1.0),
            },
        ),
    );
    assert_eq!(gamma.stages[0].blend_gamma, BlendGamma(1.0));
    for bad in [0.0, -1.0, 0.09, 5.01, f64::NAN, f64::INFINITY] {
        refused(
            &ws,
            stage_prop(
                1,
                StageProperty::BlendGamma {
                    value: BlendGamma(bad),
                },
            ),
        );
    }
    let masked = round_trip(
        &ws,
        stage_prop(
            1,
            StageProperty::Mask {
                value: Some(MediaRef::new("/shows/oval.png")),
            },
        ),
    );
    round_trip(&masked, stage_prop(1, StageProperty::Mask { value: None }));
    for bad in ["", "a\u{7}b.png"] {
        refused(
            &ws,
            stage_prop(
                1,
                StageProperty::Mask {
                    value: Some(MediaRef::new(bad)),
                },
            ),
        );
    }
    refused(
        &ws,
        stage_prop(
            1,
            StageProperty::Mask {
                value: Some(MediaRef::new("x".repeat(MAX_MASK_PATH_BYTES + 1))),
            },
        ),
    );
    // A stage shrunk under a region's typed blend cuts it to the region; one undo puts it back.
    let shrunk = round_trip(
        &after,
        stage_prop(
            1,
            StageProperty::Size {
                width: 384,
                height: 108,
                regions: None,
            },
        ),
    );
    assert_eq!(shrunk.stages[0].regions[0].blend.right, 192);
    // So does a region resized under it.
    let narrow = round_trip(
        &after,
        region_prop(
            1,
            1,
            RegionProperty::Bounds {
                x: 0,
                y: 0,
                width: 100,
                height: 1080,
                blend: None,
            },
        ),
    );
    assert_eq!(narrow.stages[0].regions[0].blend.right, 100);
}

// ---- Warps (VID-08) ----

/// Region A's top-right corner pulled in on a 1 x 1 mesh.
fn pinned() -> Warp {
    let mut w = Warp::identity(1, 1);
    w.points[3] = [800_000, 150_000];
    w.straighten();
    w
}

fn warp_of(ws: &Workspace, region: usize) -> Option<Warp> {
    ws.stages[0].regions[region].warp.clone()
}

/// Corner pin: a region's warp is set whole, one exact undo step; on a Perspective route its
/// handles are kept on straight lines; the unwarped mesh is stored as none; mesh splits step up
/// and down as one step each, undone exactly; a reset (none) is one step.
#[test]
fn corner_pin_and_mesh_splits_are_one_exact_step_each() {
    let ws = two_route_workspace();
    let set = |w: Option<Warp>| region_prop(1, 1, RegionProperty::Warp { value: w });
    let pinned_ws = round_trip(&ws, set(Some(pinned())));
    assert_eq!(warp_of(&pinned_ws, 0), Some(pinned()));
    // A handle sent out of line on a Perspective route is put back on it.
    let mut crooked = pinned();
    crooked.points[1] = [10, 900_000];
    let straightened = round_trip(&ws, set(Some(crooked)));
    assert_eq!(warp_of(&straightened, 0), Some(pinned()));
    // The unwarped mesh is no warp: no edit on an unwarped region.
    let mut work = ws.clone();
    assert!(
        !History::new()
            .execute(&mut work, set(Some(Warp::identity(1, 1))))
            .unwrap()
    );
    // Mesh splits: 1 x 1 to 4 x 2, the corners kept; back down; a reset.
    let split = round_trip(
        &pinned_ws,
        region_prop(
            1,
            1,
            RegionProperty::MeshSplits {
                columns: 4,
                rows: 2,
            },
        ),
    );
    let w = warp_of(&split, 0).unwrap();
    assert_eq!((w.columns, w.rows), (4, 2));
    assert_eq!(w.points[12], [800_000, 150_000], "the top-right node stays");
    let back = round_trip(
        &split,
        region_prop(
            1,
            1,
            RegionProperty::MeshSplits {
                columns: 1,
                rows: 1,
            },
        ),
    );
    assert_eq!(warp_of(&back, 0).unwrap().points[3], [800_000, 150_000]);
    let reset = round_trip(&split, set(None));
    assert_eq!(warp_of(&reset, 0), None);
    // Splits on an unwarped region start from the unwarped mesh.
    let fresh = round_trip(
        &ws,
        region_prop(
            1,
            1,
            RegionProperty::MeshSplits {
                columns: 2,
                rows: 2,
            },
        ),
    );
    assert_eq!(warp_of(&fresh, 0), Some(Warp::identity(2, 2)));
}

/// Every path that sets a warp refuses one no region may have and one that takes the workspace
/// past its warp-point limit; the workspace and history are left as they were.
#[test]
fn every_path_refuses_a_bad_warp_and_the_mesh_size_limit() {
    let ws = two_route_workspace();
    let mut bad = pinned();
    bad.columns = 3;
    let mut off = pinned();
    off.points[0] = [WARP_UNIT + 1, 0];
    let finest = Warp::identity(32, 32);
    for warp in [bad, off] {
        let with = |mut r: Region| {
            r.warp = Some(warp.clone());
            r
        };
        for command in [
            region_prop(
                1,
                1,
                RegionProperty::Warp {
                    value: Some(warp.clone()),
                },
            ),
            Command::AddRegion {
                stage: stage_n(1).id,
                index: 2,
                region: with(region_n(3, Some(1), 0, 10)),
            },
            Command::AddStage {
                index: 1,
                stage: {
                    let mut s = stage_n(2);
                    s.regions = vec![with(region_n(5, Some(1), 0, 1920))];
                    s
                },
            },
            Command::SetStageProperty {
                id: stage_n(1).id,
                property: StageProperty::Size {
                    width: 3840,
                    height: 1080,
                    regions: Some(vec![
                        with(region_n(1, Some(1), 0, 1920)),
                        region_n(2, Some(2), 1920, 1920),
                    ]),
                },
            },
        ] {
            assert!(matches!(
                refused(&ws, command),
                CommandError::InvalidValue(_)
            ));
        }
    }
    for (columns, rows) in [(64, 1), (3, 2), (0, 1), (1, 0)] {
        let error = refused(
            &ws,
            region_prop(1, 1, RegionProperty::MeshSplits { columns, rows }),
        );
        assert!(
            matches!(error, CommandError::InvalidValue(_)),
            "{columns}x{rows}"
        );
    }
    // The limit: four regions at the finest mesh fit (4 x 9409 points), one more at 16 x 16
    // (2401) does not, by any path.
    let mut full = round_trip(
        &ws,
        region_prop(
            1,
            1,
            RegionProperty::Warp {
                value: Some(finest.clone()),
            },
        ),
    );
    let mut history = History::new();
    assert!(
        history
            .execute(
                &mut full,
                region_prop(
                    1,
                    2,
                    RegionProperty::MeshSplits {
                        columns: 32,
                        rows: 32
                    }
                )
            )
            .unwrap()
    );
    let warped = |n: u128, w: Warp| {
        let mut r = region_n(n, Some(1), 0, 10);
        r.warp = Some(w);
        r
    };
    assert!(
        history
            .execute(
                &mut full,
                Command::AddStage {
                    index: 1,
                    stage: {
                        let mut s = stage_n(2);
                        s.regions = vec![warped(5, finest.clone()), warped(6, finest.clone())];
                        s
                    },
                },
            )
            .unwrap()
    );
    assert_eq!(
        warp_points(full.stages.iter().flat_map(|s| &s.regions)),
        4 * 9409
    );
    for command in [
        Command::AddRegion {
            stage: stage_n(1).id,
            index: 2,
            region: warped(3, Warp::identity(16, 16)),
        },
        Command::AddStage {
            index: 2,
            stage: {
                let mut s = stage_n(3);
                s.regions = vec![warped(7, Warp::identity(16, 16))];
                s
            },
        },
        Command::SetStageProperty {
            id: stage_n(1).id,
            property: StageProperty::Size {
                width: 3840,
                height: 1080,
                regions: Some(vec![
                    {
                        let mut r = region_n(1, Some(1), 0, 1920);
                        r.warp = Some(finest.clone());
                        r
                    },
                    {
                        let mut r = region_n(2, Some(2), 1920, 1920);
                        r.warp = Some(Warp::identity(32, 32));
                        r
                    },
                    warped(3, Warp::identity(16, 16)),
                ]),
            },
        },
    ] {
        assert!(matches!(
            refused(&full, command),
            CommandError::InvalidValue(_)
        ));
    }
    let mut small = full.clone();
    assert!(matches!(
        History::new().execute(
            &mut small,
            region_prop(1, 1, RegionProperty::Warp { value: None })
        ),
        Ok(true)
    ));
    assert!(matches!(
        refused(
            &full,
            Command::AddRegion {
                stage: stage_n(1).id,
                index: 2,
                region: warped(3, Warp::identity(16, 16)),
            }
        ),
        CommandError::InvalidValue(_)
    ));
    // Shrinking a warp is never refused, whatever the total.
    round_trip(
        &full,
        region_prop(
            1,
            1,
            RegionProperty::MeshSplits {
                columns: 1,
                rows: 1,
            },
        ),
    );
}

/// VID-08: a workspace warps at most `MAX_WARPED_REGIONS` regions, however few points each
/// has: every path that would warp one more is refused and leaves the workspace as it was, while
/// changing or removing a warp already there is not.
#[test]
fn every_path_refuses_a_warped_region_past_the_workspace_limit() {
    let mut ws = two_route_workspace();
    let warped = |n: u128| {
        let mut r = region_n(n, Some(1), 0, 10);
        r.warp = Some(pinned());
        r
    };
    ws.stages[0].regions[0].warp = Some(pinned());
    let mut n = 100;
    for s in 2..=3u128 {
        let mut stage = stage_n(s);
        while stage.regions.len() < MAX_REGIONS
            && warped_regions(ws.stages.iter().flat_map(|s| &s.regions)) + stage.regions.len()
                < MAX_WARPED_REGIONS
        {
            stage.regions.push(warped(n));
            n += 1;
        }
        ws.stages.push(stage);
    }
    assert_eq!(
        warped_regions(ws.stages.iter().flat_map(|s| &s.regions)),
        MAX_WARPED_REGIONS
    );
    for command in [
        region_prop(
            1,
            2,
            RegionProperty::Warp {
                value: Some(pinned()),
            },
        ),
        region_prop(
            1,
            2,
            RegionProperty::MeshSplits {
                columns: 2,
                rows: 1,
            },
        ),
        Command::AddRegion {
            stage: stage_n(1).id,
            index: 2,
            region: warped(n),
        },
        Command::AddStage {
            index: 3,
            stage: {
                let mut s = stage_n(9);
                s.regions = vec![warped(n)];
                s
            },
        },
        Command::SetStageProperty {
            id: stage_n(1).id,
            property: StageProperty::Size {
                width: 3840,
                height: 1080,
                regions: Some(vec![ws.stages[0].regions[0].clone(), {
                    let mut r = region_n(2, Some(2), 1920, 1920);
                    r.warp = Some(pinned());
                    r
                }]),
            },
        },
    ] {
        assert!(matches!(
            refused(&ws, command),
            CommandError::InvalidValue(_)
        ));
    }
    let mut other = pinned();
    other.points[0] = [100_000, 0];
    other.straighten();
    round_trip(
        &ws,
        region_prop(1, 1, RegionProperty::Warp { value: Some(other) }),
    );
    round_trip(&ws, region_prop(1, 1, RegionProperty::Warp { value: None }));
    // An unwarped region is still added.
    round_trip(
        &ws,
        Command::AddRegion {
            stage: stage_n(1).id,
            index: 2,
            region: region_n(n, Some(1), 0, 10),
        },
    );
}

/// Warp type: the route's kind is one exact step and applies to every region on it; an unknown
/// kind is refused; a Bézier route keeps handles where they are sent.
#[test]
fn the_warp_type_belongs_to_the_route() {
    let ws = two_route_workspace();
    let linear = round_trip(
        &ws,
        route_prop(
            1,
            RouteProperty::WarpKind {
                value: WarpKind::Linear,
            },
        ),
    );
    assert_eq!(linear.routes[0].warp, WarpKind::Linear);
    assert_eq!(linear.routes[1].warp, WarpKind::Perspective);
    assert!(matches!(
        refused(
            &ws,
            route_prop(
                1,
                RouteProperty::WarpKind {
                    value: WarpKind::Unknown
                }
            )
        ),
        CommandError::InvalidValue(_)
    ));
    let bezier = round_trip(
        &ws,
        route_prop(
            1,
            RouteProperty::WarpKind {
                value: WarpKind::Bezier,
            },
        ),
    );
    let mut curved = pinned();
    curved.points[1] = [300_000, 120_000];
    let after = round_trip(
        &bezier,
        region_prop(
            1,
            1,
            RegionProperty::Warp {
                value: Some(curved.clone()),
            },
        ),
    );
    assert_eq!(warp_of(&after, 0), Some(curved));
}

/// A warp drag sent as many steps with one key is one undo step that restores the unwarped
/// region exactly; redo puts back the last step.
#[test]
fn a_warp_drag_is_one_undo_step() {
    let ws = two_route_workspace();
    let mut work = ws.clone();
    let mut history = History::new();
    let mut last = None;
    for step in 1..=20u32 {
        let mut w = Warp::identity(1, 1);
        w.points[3] = [1_000_000 - step * 10_000, step * 5_000];
        w.straighten();
        last = Some(w.clone());
        history
            .execute_coalescing(
                &mut work,
                region_prop(1, 1, RegionProperty::Warp { value: Some(w) }),
                Some("warp-drag-1"),
            )
            .unwrap();
    }
    assert_eq!(warp_of(&work, 0), last);
    assert!(history.undo(&mut work).unwrap());
    assert_eq!(work, ws, "one undo: unwarped exactly");
    assert!(!history.can_undo());
    assert!(history.redo(&mut work).unwrap());
    assert_eq!(warp_of(&work, 0), last);
}

/// Regression: undo after a Perspective drag puts a Bézier curve made earlier back exactly, not
/// with its handles straightened (an undo restores, it does not edit).
#[test]
fn undo_of_a_warp_on_a_perspective_route_brings_back_a_bezier_curve_exactly() {
    let mut work = two_route_workspace();
    let mut history = History::new();
    let kind = |value| route_prop(1, RouteProperty::WarpKind { value });
    history.execute(&mut work, kind(WarpKind::Bezier)).unwrap();
    let mut curve = Warp::identity(1, 1);
    curve.points[1] = [333_333, 200_000];
    history
        .execute(
            &mut work,
            region_prop(
                1,
                1,
                RegionProperty::Warp {
                    value: Some(curve.clone()),
                },
            ),
        )
        .unwrap();
    assert_eq!(
        warp_of(&work, 0),
        Some(curve.clone()),
        "Bézier keeps the handle"
    );
    history
        .execute(&mut work, kind(WarpKind::Perspective))
        .unwrap();
    let mut dragged = curve.clone();
    dragged.points[3] = [900_000, 100_000];
    history
        .execute(
            &mut work,
            region_prop(
                1,
                1,
                RegionProperty::Warp {
                    value: Some(dragged),
                },
            ),
        )
        .unwrap();
    assert_ne!(
        warp_of(&work, 0).map(|w| w.points[1]),
        Some(curve.points[1]),
        "straightened"
    );
    assert!(history.undo(&mut work).unwrap());
    assert_eq!(
        warp_of(&work, 0),
        Some(curve.clone()),
        "the curve back exactly"
    );
    assert!(history.undo(&mut work).unwrap());
    assert!(history.redo(&mut work).unwrap());
    assert_eq!(warp_of(&work, 0), Some(curve));
}

#[test]
fn a_workspace_osc_port_is_set_undone_and_refused_at_zero() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    assert_eq!(ws.settings.osc_port, DEFAULT_OSC_PORT);
    history
        .execute(&mut ws, setting(WorkspaceSetting::OscPort { value: 53010 }))
        .unwrap();
    assert_eq!(ws.settings.osc_port, 53010);
    let before = ws.clone();
    let error = history
        .execute(&mut ws, setting(WorkspaceSetting::OscPort { value: 0 }))
        .unwrap_err();
    assert!(matches!(error, CommandError::InvalidModel(_)), "{error:?}");
    assert_eq!(ws, before, "a refused port changes nothing");
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws.settings.osc_port, DEFAULT_OSC_PORT);
}

#[test]
fn a_workspace_plain_text_port_is_set_undone_and_refused_at_zero_or_on_the_osc_port() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    assert_eq!(ws.settings.osc_text_port, DEFAULT_OSC_TEXT_PORT);
    history
        .execute(
            &mut ws,
            setting(WorkspaceSetting::OscTextPort { value: 53600 }),
        )
        .unwrap();
    assert_eq!(ws.settings.osc_text_port, 53600);
    let before = ws.clone();
    for bad in [
        WorkspaceSetting::OscTextPort { value: 0 },
        WorkspaceSetting::OscTextPort {
            value: ws.settings.osc_port,
        },
        // Nor the other way round: an OSC port on the plain-text port.
        WorkspaceSetting::OscPort { value: 53600 },
    ] {
        let error = history.execute(&mut ws, setting(bad.clone())).unwrap_err();
        assert!(
            matches!(error, CommandError::InvalidModel(_)),
            "{bad:?}: {error:?}"
        );
        assert_eq!(ws, before, "a refused port changes nothing");
    }
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(ws.settings.osc_text_port, DEFAULT_OSC_TEXT_PORT);
}

/// A custom OSC address is set, refused with its reason in words (bad syntax, another action's,
/// a dictionary address), cleared, and undone back to the one before.
#[test]
fn a_custom_osc_address_is_set_refused_and_undone() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    let set = |action, address: Option<&str>| {
        setting(WorkspaceSetting::OscControl {
            action,
            address: address.map(str::to_owned),
        })
    };
    history
        .execute(&mut ws, set(OscControlAction::Go, Some("/my/go")))
        .unwrap();
    assert_eq!(
        ws.settings.osc_controls.get(OscControlAction::Go),
        Some("/my/go")
    );
    let before = ws.clone();
    for (action, address, reason) in [
        (OscControlAction::Go, "", "the address is empty"),
        (
            OscControlAction::Go,
            "my/go",
            "an OSC address starts with a slash (/)",
        ),
        (
            OscControlAction::Go,
            "/my go",
            "an OSC address cannot hold a space",
        ),
        (
            OscControlAction::Go,
            "/my/*",
            "an OSC address cannot hold the character *",
        ),
        (
            OscControlAction::PanicAll,
            "/my/go",
            "the address is already the GO address",
        ),
        (
            OscControlAction::PanicAll,
            "/go",
            "the address is taken by the OSC dictionary",
        ),
    ] {
        let error = history
            .execute(&mut ws, set(action, Some(address)))
            .unwrap_err();
        assert!(
            matches!(error, CommandError::OscAddressRefused { .. }),
            "{address:?}: {error:?}"
        );
        assert_eq!(error.to_string(), reason, "{address:?}");
        assert_eq!(ws, before, "a refused address changes nothing");
    }
    let long = format!("/{}", "a".repeat(255));
    let error = history
        .execute(&mut ws, set(OscControlAction::Go, Some(&long)))
        .unwrap_err();
    assert_eq!(error.to_string(), "the address is longer than 255 bytes");
    // A new address for the same action, then cleared; each undo puts the one before back.
    history
        .execute(&mut ws, set(OscControlAction::Go, Some("/my/go2")))
        .unwrap();
    history
        .execute(&mut ws, set(OscControlAction::Go, None))
        .unwrap();
    assert_eq!(ws.settings.osc_controls.get(OscControlAction::Go), None);
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(
        ws.settings.osc_controls.get(OscControlAction::Go),
        Some("/my/go2")
    );
    assert!(history.undo(&mut ws).unwrap());
    assert_eq!(
        ws.settings.osc_controls.get(OscControlAction::Go),
        Some("/my/go")
    );
    // The address the GO row gave up is free for another action.
    history
        .execute(&mut ws, set(OscControlAction::Go, Some("/other")))
        .unwrap();
    history
        .execute(&mut ws, set(OscControlAction::PanicAll, Some("/my/go")))
        .unwrap();
    assert_eq!(
        ws.settings.osc_controls.action_of("/my/go"),
        Some(OscControlAction::PanicAll)
    );
}

#[test]
fn autosave_and_backup_settings_are_set_and_undone() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    for edit in [
        WorkspaceSetting::Autosave { value: false },
        WorkspaceSetting::BackupAutomatically { value: false },
        WorkspaceSetting::BackupBeforeSaving { value: false },
        WorkspaceSetting::RotateBackups { value: false },
    ] {
        history.execute(&mut ws, setting(edit)).unwrap();
    }
    let s = &ws.settings;
    assert!(!s.autosave && !s.backup_automatically && !s.backup_before_saving && !s.rotate_backups);
    for _ in 0..4 {
        assert!(history.undo(&mut ws).unwrap());
    }
    let s = &ws.settings;
    assert!(s.autosave && s.backup_automatically && s.backup_before_saving && s.rotate_backups);
}

// ---------------------------------------------------------------------------------------------
// Cue templates (CUE-10)

fn template_of(kind: CueKind, n: u128) -> Cue {
    let mut c = cue(n, kind);
    c.triggers.hotkey_enabled = false;
    // A template's file is an absolute path, so the cue it makes needs no rebasing.
    if let CueKind::Audio { media, .. } | CueKind::Video { media, .. } = &mut c.kind
        && let Some(m) = media.clone()
    {
        *media = Some(MediaRef::new(format!("/Volumes/Show/{}", m.as_str())));
    }
    c
}

fn set_template(kind: &str, template: Option<Cue>) -> Command {
    Command::SetCueTemplate {
        kind: kind.into(),
        template: template.map(Box::new),
    }
}

fn template_prop(kind: &str, property: CueProperty) -> Command {
    Command::SetCueTemplateProperty {
        kind: kind.into(),
        property,
    }
}

/// A template is set, edited, reset, undone and redone exactly, saved and loaded back as it was,
/// and a change of it reaches clients as a settings upsert.
#[test]
fn a_cue_template_sets_edits_resets_and_undoes_exactly() {
    let ws = workspace(vec![memo(2)]);
    let mut work = round_trip(&ws, set_template("audio", Some(template_of(audio(), 900))));
    let mut history = History::new();
    history
        .execute(
            &mut work,
            set_template("audio", Some(template_of(audio(), 900))),
        )
        .unwrap();
    // The same template again is not an edit.
    assert!(
        !history
            .execute(
                &mut work,
                set_template("audio", Some(template_of(audio(), 900)))
            )
            .unwrap()
    );
    let before_edit = work.clone();
    let edit = template_prop("audio", CueProperty::PreWait { value: 2.5 });
    let footprint = edit.footprint();
    history.execute(&mut work, edit).unwrap();
    assert_eq!(work.settings.cue_templates["audio"].pre_wait, 2.5);
    assert_clean(&work);
    let (upserts, _) = model_changes(&work, &footprint);
    assert!(upserts.iter().any(|u| matches!(u, Upsert::Settings { .. })));
    // Cues already made are not changed.
    assert_eq!(work.cue_lists[0].cues, ws.cue_lists[0].cues);
    history.undo(&mut work).unwrap();
    assert_eq!(work, before_edit);
    history.redo(&mut work).unwrap();
    let edited = work.clone();
    history
        .execute(&mut work, set_template("audio", None))
        .unwrap();
    assert!(work.settings.cue_templates.is_empty());
    history.undo(&mut work).unwrap();
    assert_eq!(work, edited, "a reset gives the previous template back");
    // Saved and loaded back with its templates.
    let loaded = load_show(&save_show(&work).unwrap()).unwrap();
    assert_eq!(
        loaded.workspace.settings.cue_templates,
        work.settings.cue_templates
    );
}

/// A value a real cue refuses is refused in a template with the same reason, and the template
/// keeps its previous value; a template of the wrong shape is refused whole.
#[test]
fn a_cue_template_refuses_what_a_cue_refuses() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            set_template(
                "wait",
                Some(template_of(CueKind::Wait { duration: 5.0 }, 900)),
            ),
        )
        .unwrap();
    let kept = ws.clone();
    for property in [
        CueProperty::PreWait { value: -1.0 },
        CueProperty::PostWait { value: f64::NAN },
        CueProperty::Duration { value: 100_000.0 },
    ] {
        let template_error = history
            .execute(&mut ws, template_prop("wait", property.clone()))
            .unwrap_err();
        let mut real = workspace(vec![cue(900, CueKind::Wait { duration: 5.0 })]);
        let cue_error = real
            .apply(Command::SetCueProperty {
                id: cue_id(900),
                property,
            })
            .unwrap_err();
        assert_eq!(template_error.to_string(), cue_error.to_string());
        assert_eq!(ws, kept, "a refused edit changes nothing");
    }
    // Whole templates: a value out of range, the wrong type, a Group's children, a number, a hotkey.
    let mut late = template_of(CueKind::Wait { duration: 5.0 }, 901);
    late.pre_wait = -3.0;
    let mut numbered = template_of(CueKind::Wait { duration: 5.0 }, 902);
    numbered.number = Some("7".into());
    let mut keyed = template_of(CueKind::Wait { duration: 5.0 }, 903);
    keyed.triggers.hotkey_enabled = true;
    let full_group = template_of(group(vec![memo(5)]), 904);
    for (kind, template) in [
        ("wait", late),
        ("wait", numbered),
        ("wait", keyed),
        ("memo", template_of(CueKind::Wait { duration: 5.0 }, 905)),
        ("group", full_group),
        ("hovercraft", template_of(CueKind::Memo, 906)),
    ] {
        assert!(
            history
                .execute(&mut ws, set_template(kind, Some(template)))
                .is_err(),
            "{kind}"
        );
        assert_eq!(ws, kept);
    }
    // No template to edit yet, a hotkey, and a change of type.
    assert!(
        history
            .execute(
                &mut ws,
                template_prop("fade", CueProperty::PreWait { value: 1.0 })
            )
            .is_err()
    );
    let hotkey = Triggers {
        midi: Default::default(),
        hotkey: Some(Hotkey {
            key: "a".into(),
            modifiers: Modifiers::default(),
        }),
        hotkey_enabled: true,
        wall_clock: Default::default(),
        timecode: Default::default(),
    };
    assert!(
        history
            .execute(
                &mut ws,
                template_prop("wait", CueProperty::Triggers { value: hotkey })
            )
            .is_err()
    );
    assert!(
        history
            .execute(
                &mut ws,
                template_prop(
                    "wait",
                    CueProperty::Kind {
                        value: CueKind::Memo
                    }
                )
            )
            .is_err()
    );
    assert_eq!(ws, kept);
}

/// A level out of range is refused, as on a cue, and lowering the maximum later
/// brings the templates' levels down in the one step that lowers it.
#[test]
fn a_cue_template_keeps_its_levels_within_the_volume_limits() {
    let mut ws = workspace(vec![]);
    let mut loud = template_of(audio(), 900);
    if let CueKind::Audio { levels, .. } = &mut loud.kind {
        levels.master_db = 40.0;
    }
    let mut history = History::new();
    // Past the range a level can be at all: refused, as for a cue.
    assert!(
        history
            .execute(&mut ws, set_template("audio", Some(loud.clone())))
            .is_err()
    );
    if let CueKind::Audio { levels, .. } = &mut loud.kind {
        levels.master_db = 12.0;
    }
    history
        .execute(&mut ws, set_template("audio", Some(loud)))
        .unwrap();
    let master = |ws: &Workspace| match &ws.settings.cue_templates["audio"].kind {
        CueKind::Audio { levels, .. } => levels.master_db,
        _ => panic!(),
    };
    assert_eq!(master(&ws), 12.0);
    let mut ids = 5000;
    let prepared = setting(WorkspaceSetting::OutputMaxDb { value: -6.0 })
        .prepare(
            &ws,
            &MediaPaths {
                show_dir: None,
                style: PathStyle::Posix,
            },
            &mut || {
                ids += 1;
                cue_id(ids)
            },
        )
        .unwrap();
    history.execute(&mut ws, prepared).unwrap();
    assert_eq!(master(&ws), -6.0);
    assert_clean(&ws);
    history.undo(&mut ws).unwrap();
    assert_eq!(
        master(&ws),
        12.0,
        "one undo brings the template and the limit back"
    );
}

/// A show whose templates are damaged loads: a template of another type, a numbered or keyed
/// one is mended or dropped with a warning, never refused, and an unknown type is dropped.
#[test]
fn a_damaged_cue_template_is_mended_on_load() {
    let mut ws = workspace(vec![]);
    let mut numbered = template_of(CueKind::Wait { duration: 5.0 }, 901);
    numbered.number = Some("3".into());
    ws.settings.cue_templates.insert("wait".into(), numbered);
    ws.settings.cue_templates.insert(
        "memo".into(),
        template_of(CueKind::Wait { duration: 1.0 }, 902),
    );
    ws.settings
        .cue_templates
        .insert("hovercraft".into(), template_of(CueKind::Memo, 903));
    let mut late = template_of(
        CueKind::Load {
            target: None,
            load_to_time: 0.0,
        },
        904,
    );
    late.pre_wait = 9.0e9;
    ws.settings.cue_templates.insert("load".into(), late);
    let mut relative = template_of(audio(), 905);
    if let CueKind::Audio { media, .. } = &mut relative.kind {
        *media = Some(MediaRef::new("a.wav"));
    }
    ws.settings.cue_templates.insert("audio".into(), relative);
    let issues = repair(&mut ws);
    assert!(!issues.is_empty());
    assert_eq!(
        ws.settings.cue_templates.keys().collect::<Vec<_>>(),
        ["audio", "load", "wait"]
    );
    assert_eq!(
        ws.settings.cue_templates["audio"].kind.media(),
        None,
        "a relative file is cleared"
    );
    assert_eq!(ws.settings.cue_templates["wait"].number, None);
    assert!(ws.settings.cue_templates["load"].pre_wait <= MAX_TIME);
    assert_clean(&ws);
}

/// A drag in the template's inspector (many edits of one value, one coalesce key) is one undo step.
#[test]
fn a_cue_template_drag_is_one_undo_step() {
    let mut ws = workspace(vec![]);
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            set_template(
                "wait",
                Some(template_of(CueKind::Wait { duration: 5.0 }, 900)),
            ),
        )
        .unwrap();
    let start = ws.clone();
    for n in 1..=20 {
        history
            .execute_coalescing(
                &mut ws,
                template_prop(
                    "wait",
                    CueProperty::PreWait {
                        value: f64::from(n),
                    },
                ),
                Some("template-wait-pre-wait"),
            )
            .unwrap();
    }
    assert_eq!(ws.settings.cue_templates["wait"].pre_wait, 20.0);
    history.undo(&mut ws).unwrap();
    assert_eq!(ws, start);
}

#[test]
fn a_cue_template_refuses_a_relative_file() {
    let mut ws = workspace(vec![]);
    let mut relative = template_of(audio(), 900);
    if let CueKind::Audio { media, .. } = &mut relative.kind {
        *media = Some(MediaRef::new("a.wav"));
    }
    assert!(
        History::new()
            .execute(&mut ws, set_template("audio", Some(relative)))
            .is_err()
    );
    assert!(ws.settings.cue_templates.is_empty());
}

/// A template's id is not a cue id: a template with a cue's id, or another template's, is set
/// and the show still saves and loads back whole. A cue made from a template takes a new id.
#[test]
fn a_cue_template_with_a_cues_id_still_saves() {
    let mut ws = workspace(vec![memo(2)]);
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            set_template("memo", Some(template_of(CueKind::Memo, 2))),
        )
        .unwrap();
    history
        .execute(
            &mut ws,
            set_template(
                "wait",
                Some(template_of(CueKind::Wait { duration: 1.0 }, 2)),
            ),
        )
        .unwrap();
    assert_clean(&ws);
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.workspace, ws);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
}

/// A cue added with the id a stored template has is a new cue like any other, and the show
/// still saves.
#[test]
fn a_cue_added_with_a_templates_id_still_saves() {
    let mut ws = workspace(vec![memo(2)]);
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            set_template("memo", Some(template_of(CueKind::Memo, 900))),
        )
        .unwrap();
    history
        .execute(
            &mut ws,
            Command::AddCue {
                at: Position {
                    list: list_id(1),
                    parent: None,
                    index: 1,
                },
                cue: memo(900),
                auto_number: false,
            },
        )
        .unwrap();
    assert_clean(&ws);
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.workspace, ws);
}

/// A template may point at a cue of the workspace (a Fade template aimed at it); the other types'
/// templates are untouched. A cue that is gone is no refusal, as for a real cue: the app starts
/// the new cue with no target then.
#[test]
fn a_cue_template_may_target_a_cue_of_the_workspace() {
    let mut ws = workspace(vec![audio_at(1, 0.0, 0.0), memo(2)]);
    let mut history = History::new();
    history
        .execute(
            &mut ws,
            set_template("fade", Some(template_of(fade(1), 901))),
        )
        .unwrap();
    assert!(matches!(
        &ws.settings.cue_templates["fade"].kind,
        CueKind::Fade { target, .. } if *target == Some(cue_id(1))
    ));
    assert_eq!(
        ws.settings.cue_templates.len(),
        1,
        "no other type has a template"
    );
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(
        loaded.workspace.settings.cue_templates,
        ws.settings.cue_templates
    );
}

// ---- Every command's footprint ----

/// Every command kind there is, as the decoder names them, so a new one cannot be left out.
fn command_kinds() -> std::collections::BTreeSet<String> {
    let error = serde_json::from_str::<Command>(r#"{"type":"no_such_command"}"#)
        .unwrap_err()
        .to_string();
    let (_, kinds) = error.split_once("expected one of").unwrap();
    let kinds = kinds.split('`').skip(1).step_by(2);
    kinds.map(str::to_owned).collect()
}

fn midi_n(n: u128) -> MidiPatch {
    MidiPatch {
        id: MidiPatchId(uuid::Uuid::from_u128(0x8000 + n)),
        name: format!("MIDI {n}"),
        device: None,
    }
}

fn input_n(n: u128) -> InputPatch {
    InputPatch {
        id: input_id(n),
        ..input_patch()
    }
}

/// Two of everything a command names. Cue 1 fades cue 2, which is on patch 1; Group 3 holds memos 4
/// and 5; list 2 holds cue 6; cart 3 holds cues 7 and 8. Auditions go to the second of each patch
/// and to stage 2, so removing one changes a setting too.
fn footprint_ws() -> Workspace {
    let memo = |n| cue(n, CueKind::Memo);
    let mut ws = workspace(vec![
        cue(1, fade(2)),
        audio_on(2, 1),
        cue(3, group(vec![memo(4), memo(5)])),
    ]);
    ws.patches.push(patch(2, 2));
    ws.network_patches.push(net(2));
    ws.midi_patches = vec![midi_n(1), midi_n(2)];
    ws.input_patches = vec![input_n(1), input_n(2)];
    ws.routes = vec![route_n(1), route_n(2)];
    fill_guide_colours(&mut ws.routes);
    ws.stages = vec![stage_n(1), stage_n(2)];
    ws.stages[0].regions = vec![region_n(1, Some(1), 0, 960)];
    let mut history = History::new();
    for command in [
        Command::AddCueList {
            index: 1,
            id: list_id(2),
            name: "Second".into(),
        },
        Command::AddCart {
            index: 2,
            id: list_id(3),
            name: "Cart".into(),
            grid: Default::default(),
        },
        Command::Paste {
            at: at(2, None, 0),
            cues: vec![memo(6)],
        },
        Command::Paste {
            at: at(3, None, 0),
            cues: vec![memo(7), memo(8)],
        },
        add_pass(0, "4821", rights(true, true, false)),
        set_template("memo", Some(template_of(CueKind::Memo, 90))),
        audition(AuditionRow::Audio {
            value: AuditionOutput::Patch(patch_id(2)),
        }),
        audition(AuditionRow::Network {
            value: AuditionOutput::Patch(net_id(2)),
        }),
        audition(AuditionRow::Midi {
            value: AuditionOutput::Patch(midi_n(2).id),
        }),
        audition(AuditionRow::Video {
            value: AuditionVideo::Stage(stage_n(2).id),
        }),
    ] {
        assert!(history.execute(&mut ws, command).unwrap());
    }
    ws
}

fn at(list: u128, parent: Option<u128>, index: usize) -> Position {
    Position {
        list: list_id(list),
        parent: parent.map(cue_id),
        index,
    }
}

/// At least one of each command kind, each of which changes [`footprint_ws`].
fn footprint_commands() -> Vec<Command> {
    let memo = |n| cue(n, CueKind::Memo);
    let named = || CueProperty::Name {
        value: "New".into(),
    };
    let tile = |row, column| CartPosition { row, column };
    vec![
        Command::AddCue {
            at: at(1, Some(3), 1),
            cue: cue(20, group(vec![memo(21)])),
            auto_number: true,
        },
        Command::Paste {
            at: at(1, None, 0),
            cues: vec![memo(20), memo(21)],
        },
        // What the Fade is aimed at, and a Group with its cues.
        Command::RemoveCue { id: cue_id(2) },
        Command::RemoveCue { id: cue_id(3) },
        Command::MoveCue {
            id: cue_id(3),
            index: 0,
        },
        // Into a Group, to another list, and onto a cart, which gives the cue a tile.
        Command::ReparentCue {
            id: cue_id(2),
            to: at(1, Some(3), 0),
        },
        Command::ReparentCue {
            id: cue_id(3),
            to: at(2, None, 0),
        },
        Command::ReparentCue {
            id: cue_id(2),
            to: at(3, None, 0),
        },
        Command::SetCueProperty {
            id: cue_id(2),
            property: CueProperty::Kind {
                value: CueKind::Memo,
            },
        },
        Command::BatchSet {
            ids: vec![cue_id(1), cue_id(5)],
            property: named(),
        },
        Command::SetCueNumbers {
            numbers: vec![NumberAssignment {
                id: cue_id(4),
                number: Some("44".into()),
            }],
        },
        Command::Renumber {
            ids: vec![cue_id(1), cue_id(3), cue_id(4)],
            start: 100.0,
            increment: 1.0,
            prefix: String::new(),
            suffix: String::new(),
        },
        // Cues grouped as the apps do it, then the Group they came from removed.
        Command::Transaction {
            commands: vec![
                Command::AddCue {
                    at: at(1, None, 0),
                    cue: cue(20, group(vec![])),
                    auto_number: false,
                },
                Command::ReparentCue {
                    id: cue_id(2),
                    to: at(1, Some(20), 0),
                },
                Command::ReparentCue {
                    id: cue_id(4),
                    to: at(1, Some(20), 1),
                },
                Command::RemoveCue { id: cue_id(3) },
            ],
        },
        Command::MoveCartCue {
            id: cue_id(7),
            to: tile(4, 4),
        },
        Command::SwapCartCues {
            a: cue_id(7),
            b: cue_id(8),
        },
        minimum_limit(-3.0),
        // Prepared as the engine does: the levels above it are lowered with it.
        prepared(
            &footprint_ws(),
            setting(WorkspaceSetting::OutputMaxDb { value: -6.0 }),
        ),
        set_template("memo", None),
        template_prop("memo", named()),
        Command::RenameWorkspace { name: "New".into() },
        add_pass(1, "99", rights(true, false, false)),
        remove_pass("4821"),
        Command::SetOscRights {
            target: OscRightsTarget::Passcode {
                passcode: "4821".into(),
            },
            rights: rights(true, false, true),
        },
        Command::AddPatch {
            index: 0,
            patch: patch(3, 2),
        },
        // One a cue plays on, one an audition goes to.
        Command::RemovePatch {
            id: patch_id(1),
            even_if_used: true,
        },
        Command::RemovePatch {
            id: patch_id(2),
            even_if_used: false,
        },
        Command::MovePatch {
            id: patch_id(1),
            index: 1,
        },
        patch_prop(1, PatchProperty::ChannelCount { value: 1 }),
        Command::AddNetworkPatch {
            index: 0,
            patch: net(3),
        },
        Command::RemoveNetworkPatch {
            id: net_id(2),
            even_if_used: false,
        },
        Command::MoveNetworkPatch {
            id: net_id(1),
            index: 1,
        },
        Command::SetNetworkPatchProperty {
            id: net_id(1),
            property: NetworkPatchProperty::Port { value: 1 },
        },
        Command::AddMidiPatch {
            index: 0,
            patch: midi_n(3),
        },
        Command::RemoveMidiPatch {
            id: midi_n(2).id,
            even_if_used: false,
        },
        Command::MoveMidiPatch {
            id: midi_n(1).id,
            index: 1,
        },
        Command::SetMidiPatchProperty {
            id: midi_n(1).id,
            property: MidiPatchProperty::Name {
                value: "New".into(),
            },
        },
        Command::AddInputPatch {
            index: 0,
            patch: input_n(3),
        },
        Command::RemoveInputPatch {
            id: input_id(2),
            even_if_used: false,
        },
        Command::MoveInputPatch {
            id: input_id(1),
            index: 1,
        },
        Command::SetInputPatchProperty {
            id: input_id(1),
            property: InputPatchProperty::Name {
                value: "New".into(),
            },
        },
        Command::AddStage {
            index: 0,
            stage: stage_n(3),
        },
        Command::RemoveStage { id: stage_n(2).id },
        Command::MoveStage {
            id: stage_n(1).id,
            index: 1,
        },
        stage_prop(1, StageProperty::Layer { value: 7 }),
        Command::AddRoute {
            index: 0,
            route: route_n(3),
            regions: vec![],
        },
        // The one a region is on.
        Command::RemoveRoute { id: route_n(1).id },
        Command::MoveRoute {
            id: route_n(1).id,
            index: 1,
        },
        route_prop(1, RouteProperty::Rotation { value: 90 }),
        Command::AddRegion {
            stage: stage_n(1).id,
            index: 1,
            region: region_n(2, Some(2), 960, 960),
        },
        Command::RemoveRegion {
            stage: stage_n(1).id,
            id: region_n(1, None, 0, 1).id,
        },
        region_prop(1, 1, RegionProperty::Route { value: None }),
        Command::AddCueList {
            index: 0,
            id: list_id(4),
            name: "New".into(),
        },
        // With their cues.
        Command::RemoveCueList { id: list_id(1) },
        Command::RemoveCueList { id: list_id(3) },
        Command::MoveCueList {
            id: list_id(1),
            index: 1,
        },
        Command::RenameCueList {
            id: list_id(1),
            name: "New".into(),
        },
        Command::SetCueListNumber {
            id: list_id(1),
            number: Some("9".into()),
        },
        Command::SetCueListTimecode {
            id: list_id(1),
            timecode: TimecodeSync {
                sync: true,
                ..Default::default()
            },
        },
        Command::SetCueListProperty {
            id: list_id(1),
            property: CueProperty::Armed { value: false },
        },
        Command::AddCart {
            index: 0,
            id: list_id(4),
            name: "New".into(),
            grid: Default::default(),
        },
        Command::SetCartGrid {
            id: list_id(3),
            grid: CartGrid {
                rows: 2,
                columns: 2,
            },
        },
    ]
}

/// Whatever a command, its undo or its redo changes is in that step's footprint: a client sent only
/// what it names holds the workspace, and a cue engine told only of it, as the control loop tells it,
/// has missed nothing. A command added later fails here until it is in [`footprint_commands`].
#[test]
fn the_footprint_of_every_command_and_its_undo_and_redo_names_all_it_changed() {
    let mut left = command_kinds();
    // Never applied: `prepare` makes it a `Paste`.
    assert!(left.remove("paste_clipboard"));
    let base = footprint_ws();
    for command in footprint_commands() {
        let kind = serde_json::to_value(&command).unwrap()["type"].clone();
        left.remove(kind.as_str().unwrap());
        let (mut ws, mut mirror, mut history) = (base.clone(), base.clone(), History::new());
        let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
        engine.set_edit_cross_check(true);
        engine.model_changed();
        engine.handle(&ws, Input::Tick, 0);
        for step in ["done", "undone", "redone", "undone again"] {
            let before = ws.clone();
            let (footprint, changed) = match step {
                "done" => (
                    command.footprint(),
                    history.execute(&mut ws, command.clone()),
                ),
                "redone" => (
                    history.peek_redo().unwrap().footprint(),
                    history.redo(&mut ws),
                ),
                _ => (
                    history.peek_undo().unwrap().footprint(),
                    history.undo(&mut ws),
                ),
            };
            assert_eq!(changed, Ok(true), "{command:?} {step}");
            assert_ne!(ws, before, "{command:?} {step}");
            let (upserts, deletes) = model_changes(&ws, &footprint);
            mirror.apply_changes(&upserts, &deletes).unwrap();
            assert_eq!(mirror, ws, "{command:?} {step}: a client's copy");
            if footprint.is_model_wide() {
                engine.model_changed();
            } else {
                engine.model_changed_cues(&footprint);
            }
            engine.handle(&ws, Input::Tick, 0);
            let missed = engine.unsignalled_model_changes();
            assert_eq!(missed, 0, "{command:?} {step}: the cue engine");
            assert_eq!(
                engine.verify_problem_cache(&ws),
                Ok(()),
                "{command:?} {step}"
            );
        }
    }
    assert!(left.is_empty(), "no command here of kind {left:?}");
}
