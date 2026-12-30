// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Show-file format: round trips, fixtures, migration, refusals and hostile input
//! (NFR-03, NFR-32, NFR-40, QA-04).

mod common;

use common::*;
use openlab_core::*;
use proptest::prelude::*;
use proptest::{collection::vec, option};

/// The current format (golden: saved files must match it byte for byte).
const EXAMPLE: &str = include_str!("../../../fixtures/show/v9-example.openlab");
const V8_EXAMPLE: &str = include_str!("../../../fixtures/show/v8-example.openlab");
const V7_EXAMPLE: &str = include_str!("../../../fixtures/show/v7-example.openlab");
const V6_EXAMPLE: &str = include_str!("../../../fixtures/show/v6-example.openlab");
const V5_EXAMPLE: &str = include_str!("../../../fixtures/show/v5-example.openlab");
const V4_EXAMPLE: &str = include_str!("../../../fixtures/show/v4-example.openlab");
const V3_EXAMPLE: &str = include_str!("../../../fixtures/show/v3-example.openlab");
const V3_NO_PASSCODE: &str = include_str!("../../../fixtures/show/v3-no-passcode.openlab");
const V2_EXAMPLE: &str = include_str!("../../../fixtures/show/v2-example.openlab");
const V1_EXAMPLE: &str = include_str!("../../../fixtures/show/v1-example.openlab");
const V0_EXAMPLE: &str = include_str!("../../../fixtures/show/v0-example.openlab");

/// The current example as an older fixture migrates to: the same show without its stages,
/// Video cues and Target cue, with every cue output unnamed, no patch crosspoints or device-output levels,
/// no cue templates, input levels or trims and no Fade or Reset aimed at a patch, which only the current version's example has (optional
/// keys and a new cue kind; no migration adds them), and its Fade on the curve its older curve
/// name (logarithmic) becomes.
fn example_older() -> Workspace {
    let mut ws = load_show(EXAMPLE).unwrap().workspace;
    // A Network cue's duration and fade are keys only the current example has (its Network
    // cue is inside a group).
    fn plain_network(cues: &mut [Cue]) {
        for cue in cues {
            match &mut cue.kind {
                CueKind::Network { send, .. } => **send = NetworkSend::default(),
                CueKind::Group { children, .. } => plain_network(children),
                _ => {}
            }
        }
    }
    // Effects are an optional key only the current example has (its patches' go below).
    fn without_effects(cues: &mut [Cue]) {
        for cue in cues {
            match &mut cue.kind {
                CueKind::Audio { effects, .. } => *effects = Default::default(),
                CueKind::Fade {
                    effects,
                    picture_effects,
                    ..
                } => {
                    **effects = Default::default();
                    **picture_effects = Default::default();
                }
                // Nor a playlist's crossfade.
                CueKind::Group {
                    crossfade,
                    children,
                    ..
                } => {
                    **crossfade = Default::default();
                    without_effects(children);
                }
                _ => {}
            }
        }
    }
    // Nor does an older one have the patch that sends text, an optional key too.
    ws.network_patches.truncate(1);
    for list in &mut ws.cue_lists {
        plain_network(&mut list.cues);
        without_effects(&mut list.cues);
        // Timecode settings and triggers are keys only the current example has.
        list.timecode = TimecodeSync::default();
        for cue in list.cues.iter_mut() {
            cue.triggers.timecode = TimecodeTrigger::default();
        }
    }
    ws.settings.cue_templates.clear();
    for cue in ws.cue_lists.iter_mut().flat_map(|l| l.cues.iter_mut()) {
        if let CueKind::Fade {
            curve,
            geometry,
            path,
            levels,
            ..
        } = &mut cue.kind
        {
            // A Fade's gangs and input levels are optional keys only the current example has.
            levels.gangs.clear();
            levels.input_db.clear();
            *curve = FadeCueCurve::like(FadeCurve::Logarithmic);
            **geometry = FadeGeometry::default();
            **path = FadePath::default();
        }
        if let Some(levels) = cue.kind.levels_mut() {
            levels.input_db.clear();
            levels.trim_db = 0.0;
            levels.output_trim_db.clear();
        }
        match &mut cue.kind {
            CueKind::Fade { patch_levels, .. } => **patch_levels = PatchFadeLevels::default(),
            CueKind::Reset {
                target_type,
                target_patch,
                ..
            } => {
                *target_type = TargetType::Cue;
                *target_patch = None;
            }
            _ => {}
        }
    }
    ws.stages.clear();
    ws.routes.clear();
    // Carts and their tile size are keys only the current example has.
    ws.cue_lists.retain(|l| !l.is_cart());
    ws.settings.cart_tile_size = RowSize::Medium;
    // Custom OSC addresses are an optional key only the current example has.
    ws.settings.osc_controls = OscControls::default();
    for list in &mut ws.cue_lists {
        // Cue-list numbers are an optional key only the current example has.
        list.number = None;
        list.cues.retain(|c| {
            !matches!(
                c.kind,
                CueKind::Video { .. }
                    | CueKind::Text { .. }
                    | CueKind::Target { .. }
                    | CueKind::Timecode { .. }
            )
        });
    }
    for output in ws.patches.iter_mut().flat_map(|p| p.outputs.iter_mut()) {
        output.name.clear();
        output.chain = Default::default();
    }
    for patch in &mut ws.patches {
        patch.crosspoints.clear();
        patch.device_outputs.clear();
    }
    for list in &mut ws.cue_lists {
        for cue in &mut list.cues {
            cue.triggers.wall_clock = WallClockTrigger::default();
            // Styled notes are an optional key only the current example has.
            cue.notes_runs.clear();
        }
    }
    for patch in &mut ws.network_patches {
        patch.interface = None;
    }
    for list in &mut ws.cue_lists {
        without_fade_shapes(&mut list.cues);
    }
    // MIDI (patches, controls, triggers and the MIDI cue) and live input (input patches and
    // the Mic cue) are only in the current example.
    fn without_midi(cues: &mut Vec<Cue>) {
        cues.retain(|c| !matches!(c.kind, CueKind::Midi { .. } | CueKind::Mic { .. }));
        for cue in cues {
            cue.triggers.midi = Default::default();
            if let CueKind::Group { children, .. } = &mut cue.kind {
                without_midi(children);
            }
        }
    }
    for list in &mut ws.cue_lists {
        without_midi(&mut list.cues);
    }
    ws.midi_patches.clear();
    ws.input_patches.clear();
    ws.settings.midi_controls = Default::default();
    ws.settings.audition = AuditionOutputs::default();
    ws
}

/// The example's Audio cue with a built-in fade shape had no fades before shapes existed, and
/// none had a rate (nor a Fade cue one to fade to).
fn without_fade_shapes(cues: &mut [Cue]) {
    for cue in cues {
        match &mut cue.kind {
            CueKind::Audio {
                rate,
                preserve_pitch,
                ..
            } => (*rate, *preserve_pitch) = (1.0, false),
            CueKind::Fade { rate, .. } => **rate = Default::default(),
            _ => {}
        }
        match &mut cue.kind {
            CueKind::Audio {
                fade_in,
                fade_out,
                fade_shape,
                ..
            } if fade_shape.is_some() => {
                *fade_shape = None;
                fade_in.duration = 0.0;
                fade_out.duration = 0.0;
            }
            CueKind::Group { children, .. } => without_fade_shapes(children),
            _ => {}
        }
    }
}

fn kind_name(kind: &CueKind) -> &'static str {
    match kind {
        CueKind::Audio { .. } => "audio",
        CueKind::Fade { .. } => "fade",
        CueKind::Group { .. } => "group",
        CueKind::Start { .. } => "start",
        CueKind::Stop { .. } => "stop",
        CueKind::Pause { .. } => "pause",
        CueKind::Load { .. } => "load",
        CueKind::Reset { .. } => "reset",
        CueKind::Devamp { .. } => "devamp",
        CueKind::GoTo { .. } => "go_to",
        CueKind::Arm { .. } => "arm",
        CueKind::Disarm { .. } => "disarm",
        CueKind::Target { .. } => "target",
        CueKind::Wait { .. } => "wait",
        CueKind::Memo => "memo",
        CueKind::Network { .. } => "network",
        CueKind::Video { .. } => "video",
        CueKind::Text { .. } => "text",
        CueKind::Timecode { .. } => "timecode",
        CueKind::Midi { .. } => "midi",
        CueKind::Mic { .. } => "mic",
    }
}

fn walk<'a>(cues: &'a [Cue], f: &mut impl FnMut(&'a Cue)) {
    for cue in cues {
        f(cue);
        walk(cue.children(), f);
    }
}

#[test]
fn golden_fixture_loads_cleanly_and_covers_every_cue_kind_and_group_mode() {
    let loaded = load_show(EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    let mut kinds = std::collections::BTreeSet::new();
    let mut modes = Vec::new();
    for list in &loaded.workspace.cue_lists {
        walk(&list.cues, &mut |cue| {
            kinds.insert(kind_name(&cue.kind));
            if let CueKind::Group { mode, .. } = &cue.kind {
                modes.push(std::mem::discriminant(mode));
            }
        });
    }
    assert_eq!(kinds.len(), 21, "{kinds:?}");
    modes.sort_by_key(|d| format!("{d:?}"));
    modes.dedup();
    assert_eq!(modes.len(), 5);
    assert_eq!(loaded.workspace.stages.len(), 1, "the example has a stage");
    let warp = loaded.workspace.stages[0].regions[0].warp.as_ref();
    assert_eq!(
        warp.map(|w| w.points[3]),
        Some([800_000, 150_000]),
        "a warped region"
    );
    assert_eq!(loaded.workspace.routes[0].warp, WarpKind::Linear);
    let soloed: Vec<_> = loaded
        .workspace
        .patches
        .iter()
        .flat_map(|p| &p.device_outputs)
        .filter(|d| d.solo)
        .map(|d| d.device_output)
        .collect();
    assert_eq!(soloed, vec![2], "the example has a soloed device output");
}

/// An autosave names its show file (its file name only holds a hash); a show file never does,
/// and the reader takes the autosave as the same workspace.
#[test]
fn an_autosave_names_its_show_file_and_loads_as_the_same_workspace() {
    let ws = load_show(EXAMPLE).unwrap().workspace;
    let plain = save_show(&ws).unwrap();
    assert_eq!(recovery_show_path(&plain), None);
    assert_eq!(save_recovery(&ws, None).unwrap(), plain);

    let autosave = save_recovery(&ws, Some("/Shows/Caf\u{e9} \"x\".openlab")).unwrap();
    assert_eq!(
        recovery_show_path(&autosave).as_deref(),
        Some("/Shows/Caf\u{e9} \"x\".openlab")
    );
    assert_eq!(
        recovery_show_path(&format!("\u{feff}{autosave}")).as_deref(),
        Some("/Shows/Caf\u{e9} \"x\".openlab")
    );
    let loaded = load_show(&autosave).unwrap();
    assert!(loaded.warnings.is_empty());
    assert_eq!(save_show(&loaded.workspace).unwrap(), plain);

    for bad in ["", "{ corrupt", "[]", r#"{"show_path":7}"#] {
        assert_eq!(recovery_show_path(bad), None, "{bad}");
    }
}

/// A show saved while a GoTo had `then_go`, a Stop had a `fade_out` and the key map had Stop All,
/// Start Selected, Stop Selected and Reset Selected opens as the current example does, with no
/// warning, and saving it writes none of those keys back.
#[test]
fn a_show_holding_the_dropped_extras_opens_clean_and_saves_without_them() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    let mut seen = 0;
    fn walk(v: &mut serde_json::Value, seen: &mut u32) {
        match v {
            serde_json::Value::Object(map) => {
                match map.get("type").and_then(|t| t.as_str()) {
                    Some("go_to") => {
                        map.insert("then_go".into(), true.into());
                        *seen += 1;
                    }
                    Some("stop") if map.contains_key("target") => {
                        map.insert(
                            "fade_out".into(),
                            serde_json::json!({"duration": 2.0, "curve": "linear"}),
                        );
                        *seen += 1;
                    }
                    _ => {}
                }
                map.values_mut().for_each(|c| walk(c, seen));
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|c| walk(c, seen)),
            _ => {}
        }
    }
    walk(&mut doc, &mut seen);
    assert!(seen >= 2, "the example has a GoTo and a Stop cue");
    let keys = doc["workspace"]["settings"]["hotkeys"]
        .as_object_mut()
        .unwrap();
    for removed in [
        "stop_all",
        "start_selected",
        "stop_selected",
        "reset_selected",
    ] {
        keys.insert(
            removed.into(),
            serde_json::json!({"key": "f9", "modifiers": {
            "shift": false, "control": false, "alt": false, "command": false}}),
        );
    }
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(loaded.warnings, load_show(EXAMPLE).unwrap().warnings);
    assert_eq!(loaded.workspace, load_show(EXAMPLE).unwrap().workspace);
    let saved = save_show(&loaded.workspace).unwrap();
    for gone in [
        "then_go",
        "stop_all",
        "start_selected",
        "stop_selected",
        "reset_selected",
    ] {
        assert!(!saved.contains(gone), "{gone} written back");
    }
    assert_eq!(saved, EXAMPLE);
}

#[test]
fn golden_fixture_is_in_canonical_form() {
    let loaded = load_show(EXAMPLE).unwrap();
    assert_eq!(save_show(&loaded.workspace).unwrap(), EXAMPLE);
    // VID-09's keys are in it: a typed region blend, a stage gamma and a mask.
    let stage = &loaded.workspace.stages[0];
    assert_eq!(stage.blend_gamma, BlendGamma(1.2));
    assert_eq!(stage.mask, Some(MediaRef::new("media/stage-mask.png")));
    assert_eq!(
        (stage.regions[1].blend.left, stage.regions[1].blend.bottom),
        (120, 60)
    );
    assert!(loaded.warnings.is_empty());
    // Styled notes and a styled part of a Text cue are in it.
    let styled = (loaded.workspace.cue_lists[0].cues.iter())
        .find(|c| !c.notes_runs.is_empty())
        .map(|c| (c.notes_runs.len(), c.notes_runs[1].underline));
    assert_eq!(styled, Some((2, true)));
    let text_runs = (loaded.workspace.cue_lists.iter())
        .flat_map(|l| &l.cues)
        .find_map(|c| match &c.kind {
            CueKind::Text { style, .. } => Some(style.runs.clone()),
            _ => None,
        });
    assert_eq!(text_runs.map(|r| r[0].font_size), Some(Some(36.0)));
}

/// A current-version show saved before the target-type key existed gets Option-T for it; a
/// cleared key stays cleared.
#[test]
fn a_show_without_the_target_type_key_gets_option_t() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    let keys = &mut doc["workspace"]["settings"]["hotkeys"];
    keys.as_object_mut().unwrap().remove("cycle_target_type");
    let loaded = load_show(&doc.to_string()).unwrap();
    let key = loaded.workspace.settings.hotkeys.cycle_target_type.unwrap();
    assert_eq!((key.key.as_str(), key.modifiers.alt), ("t", true));
    assert!(!key.modifiers.command && !key.modifiers.shift && !key.modifiers.control);
    doc["workspace"]["settings"]["hotkeys"]["cycle_target_type"] = serde_json::Value::Null;
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(loaded.workspace.settings.hotkeys.cycle_target_type, None);
}

/// A show saved before audition existed loads as a new one: sound on the cues' own patches, pictures
/// in windows, nothing sent and no effect for cues aimed at a patch. It gets the default keys, but
/// never takes a key a cue starts by.
#[test]
fn a_show_from_before_audition_loads_with_its_defaults_and_keeps_a_cues_key() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    let settings = doc["workspace"]["settings"].as_object_mut().unwrap();
    settings.remove("audition");
    let keys = settings["hotkeys"].as_object_mut().unwrap();
    keys.remove("audition_go");
    keys.remove("audition_preview");
    let loaded = load_show(&doc.to_string()).unwrap();
    let settings = &loaded.workspace.settings;
    let first = AuditionOutputs {
        audio: AuditionOutput::Unchanged,
        video: AuditionVideo::Window,
        midi: AuditionOutput::None,
        timecode: AuditionOutput::None,
        network: AuditionOutput::None,
        patch_cues: AuditionPatchCues::None,
    };
    assert_eq!(settings.audition, first);
    let new = uuid::Uuid::from_u128;
    let new = openlab_core::Workspace::new_empty(
        openlab_core::WorkspaceId(new(1)),
        openlab_core::CueListId(new(2)),
        openlab_core::PatchId(new(3)),
        openlab_core::NetworkPatchId(new(4)),
    );
    assert_eq!(new.settings.audition, first);
    // A file that says one row has the others at their defaults too.
    let mut one: serde_json::Value = doc.clone();
    one["workspace"]["settings"]["audition"] = serde_json::json!({ "audio": "none" });
    let one = load_show(&one.to_string()).unwrap().workspace;
    let audio = AuditionOutput::None;
    assert_eq!(one.settings.audition, AuditionOutputs { audio, ..first });
    let default = TransportHotkeys::default();
    assert_eq!(settings.hotkeys.audition_go, default.audition_go);
    assert_eq!(settings.hotkeys.audition_preview, default.audition_preview);
    assert!(
        !save_show(&loaded.workspace)
            .unwrap()
            .contains("\"audition\"")
    );
    // A cue already on Option-V, and Option-Space as the GO key.
    let mut ws = loaded.workspace.clone();
    let cue = &mut ws.cue_lists[0].cues[0];
    cue.triggers.hotkey = default.audition_preview.clone();
    cue.triggers.hotkey_enabled = true;
    let cue = cue.id;
    ws.settings.hotkeys.go = default.audition_go.clone();
    let mut doc = serde_json::json!({ "format_version": FORMAT_VERSION, "workspace": ws });
    let keys = doc["workspace"]["settings"]["hotkeys"]
        .as_object_mut()
        .unwrap();
    keys.remove("audition_go");
    keys.remove("audition_preview");
    let loaded = load_show(&doc.to_string()).unwrap().workspace;
    let keys = &loaded.settings.hotkeys;
    assert_eq!((&keys.audition_go, &keys.audition_preview), (&None, &None));
    assert_eq!(
        loaded.cues_with_hotkey(&default.audition_preview.unwrap()),
        vec![cue]
    );
}

/// An audition output naming a patch or stage the workspace lacks goes nowhere, never to the
/// show's output, with a warning per row; a value of another shape refuses the file.
#[test]
fn an_audition_output_that_is_not_in_the_show_loads_as_none_with_a_warning() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    let gone = "00000000-0000-0000-0000-00000000dead";
    doc["workspace"]["settings"]["audition"] = serde_json::json!({
        "audio": { "patch": gone }, "video": { "stage": gone }, "midi": { "patch": gone },
        "timecode": { "patch": gone }, "network": { "patch": gone }, "patch_cues": "unchanged",
    });
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(
        loaded.workspace.settings.audition,
        AuditionOutputs {
            audio: AuditionOutput::None,
            video: AuditionVideo::None,
            midi: AuditionOutput::None,
            timecode: AuditionOutput::None,
            network: AuditionOutput::None,
            patch_cues: AuditionPatchCues::Unchanged,
        }
    );
    let warned: Vec<&str> = (loaded.warnings.iter())
        .filter_map(|w| match w.kind {
            IssueKind::AuditionOutputMissing { row } => Some(row.name()),
            _ => None,
        })
        .collect();
    assert_eq!(warned, ["audio", "video", "midi", "timecode", "network"]);
    doc["workspace"]["settings"]["audition"]["audio"] = "window".into();
    assert!(matches!(
        load_show(&doc.to_string()),
        Err(LoadError::Model(_))
    ));
}

/// v3 had one passcode: it becomes the one row of the table with all rights, and No Passcode
/// has none, so a show that needed `/connect` still does and what it grants is what it did.
/// Apart from the table the show is the current example.
#[test]
fn v3_fixture_with_a_passcode_migrates_to_a_row_with_all_rights() {
    let loaded = load_show(V3_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed(), delays_removed()]);
    let current = example_older();
    assert_eq!(loaded.workspace, current);
    assert_eq!(
        current.settings.osc_access,
        OscAccess {
            no_passcode: OscRights::NONE,
            passcodes: vec![OscPasscode {
                passcode: "1234".into(),
                rights: OscRights::ALL,
            }],
        }
    );
}

/// v3 with no passcode (`null`) was open to every peer: No Passcode keeps all rights.
#[test]
fn v3_fixture_without_a_passcode_migrates_to_open_no_passcode_rights() {
    let loaded = load_show(V3_NO_PASSCODE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed(), delays_removed()]);
    assert_eq!(loaded.workspace.settings.osc_access, OscAccess::default());
    assert_eq!(
        loaded.workspace.settings.osc_access.no_passcode,
        OscRights::ALL
    );
    assert!(loaded.workspace.settings.osc_access.passcodes.is_empty());
    // Apart from the table it is the same show.
    let mut current = example_older();
    current.settings.osc_access = OscAccess::default();
    assert_eq!(loaded.workspace, current);
}

/// v4 had no selected-cue keys and Esc / bare arrows as transport keys: the v4
/// example (v4 defaults: Stop All Esc, playhead Down / Up) loads with those as none and the
/// app's L / P as model keys, and is otherwise the current example.
#[test]
fn v4_fixture_migrates_to_the_selected_cue_keys() {
    let loaded = load_show(V4_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed(), delays_removed()]);
    let keys = &loaded.workspace.settings.hotkeys;
    assert_eq!(keys.go.as_ref().unwrap().key, "space");
    assert_eq!(keys.load_selected.as_ref().unwrap().key, "l");
    assert_eq!(keys.pause_resume_selected.as_ref().unwrap().key, "p");
    assert_eq!(
        keys.load_selected.as_ref().unwrap().modifiers,
        Modifiers::default()
    );
    assert_eq!(loaded.workspace, example_older());
}

/// v6 dropped the Next / Previous Cue keys (QLab's key map has none and takes no arrow keys).
/// The v5 example, which has the defaults Shift-Command-Down / Up, loads without a warning for
/// them and is the current example.
#[test]
fn v5_fixture_migrates_by_dropping_the_playhead_keys() {
    let loaded = load_show(V5_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed(), delays_removed()]);
    assert_eq!(loaded.workspace, example_older());
    let migrated = migrate(serde_json::from_str(V5_EXAMPLE).unwrap(), 5).unwrap();
    let keys = &migrated["workspace"]["settings"]["hotkeys"];
    assert!(keys.get("playhead_next").is_none() && keys.get("playhead_previous").is_none());
    assert_eq!(keys["go"]["key"], "space", "the other keys stay");
    assert_eq!(migrated["format_version"], FORMAT_VERSION);
}

/// The one warning a show older than v7 whose patches delayed an output loads with.
/// Every old fixture has a global master of -2 dB, which v9 dropped.
fn master_removed() -> ValidationIssue {
    ValidationIssue {
        severity: Severity::Warning,
        cue_id: None,
        kind: IssueKind::GlobalMasterRemoved,
    }
}

fn delays_removed() -> ValidationIssue {
    ValidationIssue {
        severity: Severity::Warning,
        cue_id: None,
        kind: IssueKind::OutputDelaysRemoved,
    }
}

/// v7 dropped the patch output delays (QLab 5 has no per-output delay). The v6 example, with a
/// 2.5 ms delay on one output, loads as the current example with one warning saying the delay is
/// gone; saved, it is the current format with no trace of it.
#[test]
fn v6_fixture_migrates_by_dropping_the_output_delays_with_one_warning() {
    let loaded = load_show(V6_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed(), delays_removed()]);
    assert!(loaded.warnings[1].to_string().contains("undelayed"));
    assert_eq!(loaded.workspace, example_older());
    let migrated = migrate(serde_json::from_str(V6_EXAMPLE).unwrap(), 6).unwrap();
    let outputs = &migrated["workspace"]["patches"][0]["outputs"];
    assert!(outputs[1].get("delay_ms").is_none());
    assert_eq!(outputs[1]["level_db"], -1.5, "the other settings stay");
    assert_eq!(migrated["format_version"], FORMAT_VERSION);
    let text = save_show(&loaded.workspace).unwrap();
    assert_eq!(text, save_show(&example_older()).unwrap());
    assert_eq!(load_show(&text).unwrap().warnings, vec![]);
}

/// Only a delay that did something warns: every delay at 0 (or none written) loads silently. A
/// value that is not even a number counts as the user's; a document not shaped like a workspace
/// is left for the model parse.
#[test]
fn a_v6_output_delay_warns_only_when_it_was_set() {
    let load = |delay: Option<serde_json::Value>| {
        let mut doc: serde_json::Value = serde_json::from_str(V6_EXAMPLE).unwrap();
        for output in doc["workspace"]["patches"][0]["outputs"]
            .as_array_mut()
            .unwrap()
        {
            let output = output.as_object_mut().unwrap();
            match &delay {
                Some(d) => output.insert("delay_ms".into(), d.clone()),
                None => output.remove("delay_ms"),
            };
        }
        load_show(&doc.to_string()).unwrap()
    };
    let current = example_older();
    for (delay, warned) in [
        (Some(serde_json::json!(0.0)), false),
        (Some(serde_json::json!(0)), false),
        (None, false),
        (Some(serde_json::json!(1000.0)), true),
        (Some(serde_json::json!(-1.0)), true),
        (Some(serde_json::json!("soon")), true),
    ] {
        let show = load(delay.clone());
        let want = if warned {
            vec![master_removed(), delays_removed()]
        } else {
            vec![master_removed()]
        };
        assert_eq!(show.warnings, want, "{delay:?}");
        assert_eq!(show.workspace, current, "{delay:?}");
    }
    let not_a_workspace = r#"{"format_version": 6, "workspace": {"patches": [7, {"outputs": 3}]}}"#;
    assert!(matches!(
        load_show(not_a_workspace),
        Err(LoadError::Model(_))
    ));
    let no_workspace = r#"{"format_version": 6, "workspace": 3}"#;
    assert!(matches!(load_show(no_workspace), Err(LoadError::Model(_))));
}

/// A v5 show whose own Next / Previous Cue key is not the default loses it with one warning;
/// none or the defaults give no warning. A value that is not even a key counts as the user's.
#[test]
fn a_custom_playhead_key_is_dropped_with_one_warning() {
    let key = |k: &str, shift: bool, command: bool| {
        serde_json::json!({"key": k, "modifiers": {
            "shift": shift, "control": false, "alt": false, "command": command}})
    };
    let load = |next: serde_json::Value, previous: serde_json::Value| {
        let mut doc: serde_json::Value = serde_json::from_str(V5_EXAMPLE).unwrap();
        let keys = &mut doc["workspace"]["settings"]["hotkeys"];
        keys["playhead_next"] = next;
        keys["playhead_previous"] = previous;
        load_show(&doc.to_string()).unwrap()
    };
    let removed = |show: &LoadedShow| {
        show.warnings
            .iter()
            .filter(|w| w.kind == IssueKind::PlayheadKeysRemoved)
            .count()
    };
    let default_next = key("down", true, true);
    let default_previous = key("up", true, true);
    let none = serde_json::Value::Null;
    let current = example_older();
    for (next, previous, warnings) in [
        (default_next.clone(), default_previous.clone(), 0),
        (none.clone(), none.clone(), 0),
        (key("n", false, false), default_previous.clone(), 1),
        (default_next.clone(), key("down", false, true), 1),
        (key("n", false, false), key("m", false, false), 1),
        (serde_json::json!(7), none.clone(), 1),
    ] {
        let show = load(next, previous);
        assert_eq!(removed(&show), warnings);
        assert_eq!(show.workspace, current, "the keys are gone, nothing else");
        // Saved, it is the current format with no trace of them.
        let text = save_show(&show.workspace).unwrap();
        assert!(!text.contains("playhead_next"));
        assert_eq!(load_show(&text).unwrap().warnings, vec![]);
    }
}

/// A selected-cue key the app gave up in v4 (a cue hotkey or a transport key on L or P) stays
/// with its owner; only reserved keys are dropped (Esc with modifiers, Shift-Up), others kept;
/// hand-added v5 keys are replaced.
#[test]
fn v4_migration_keeps_every_key_a_cue_or_transport_key_had() {
    let key = |k: &str, shift: bool, command: bool| {
        serde_json::json!({"key": k, "modifiers": {
            "shift": shift, "control": false, "alt": false, "command": command}})
    };
    let mut doc: serde_json::Value = serde_json::from_str(V4_EXAMPLE).unwrap();
    let keys = &mut doc["workspace"]["settings"]["hotkeys"];
    keys["go"] = key("p", false, false);
    keys["playhead_next"] = key("down", false, true);
    keys["playhead_previous"] = key("up", true, false);
    // Thunder is a cue inside a group: the walk reaches children.
    let thunder = &mut doc["workspace"]["cue_lists"][0]["cues"][3]["kind"]["children"][0];
    assert_eq!(thunder["name"], "Thunder");
    thunder["triggers"]["hotkey"] = key("l", false, false);
    let ws = load_show(&doc.to_string()).unwrap().workspace;
    let keys = &ws.settings.hotkeys;
    assert_eq!(keys.go.as_ref().unwrap().key, "p");
    assert_eq!(keys.load_selected, None, "L is Thunder's");
    assert_eq!(keys.pause_resume_selected, None, "P is GO's");
    // Thunder still fires from L: no workspace key took it.
    assert_eq!(
        ws.cues_with_hotkey(&Hotkey {
            key: "l".into(),
            modifiers: Modifiers::default()
        }),
        vec![cue_named(&ws, "Thunder").id]
    );
    // Not shaped like a workspace: left for the model parse.
    for bad in [
        serde_json::json!({"format_version": 4, "workspace": 5}),
        serde_json::json!({"format_version": 4, "workspace": {"settings": {"hotkeys": 1}}}),
    ] {
        assert!(matches!(
            load_show(&bad.to_string()),
            Err(LoadError::Model(_))
        ));
    }
    assert!(matches!(
        migrate(serde_json::json!([1]), 4),
        Err(LoadError::Migration { from: 4, .. })
    ));
}

#[test]
fn v3_migration_edge_cases() {
    let with = |value: serde_json::Value| {
        let mut doc: serde_json::Value = serde_json::from_str(V3_EXAMPLE).unwrap();
        doc["workspace"]["settings"]["osc_passcode"] = value;
        // A hand-added table in a v3 file is replaced.
        doc["workspace"]["settings"]["osc_access"] = serde_json::json!("junk");
        load_show(&doc.to_string())
    };
    // An empty passcode meant none.
    let open = with(serde_json::json!("")).unwrap().workspace;
    assert_eq!(open.settings.osc_access, OscAccess::default());
    // A passcode that is not digits is kept (with a warning): the show must not be locked out.
    let loaded = with(serde_json::json!("hunter2")).unwrap();
    assert_eq!(
        loaded.workspace.settings.osc_access.passcodes[0].passcode,
        "hunter2"
    );
    assert!(
        loaded
            .warnings
            .iter()
            .any(|w| matches!(w.kind, IssueKind::OscPasscodeNotDigits { row: 0 }))
    );
    // A passcode of the wrong type, or settings that are no object, are left for the model
    // parse to refuse (an error, never a panic or a silently open show).
    for bad in [
        serde_json::json!(1234),
        serde_json::json!([]),
        serde_json::json!({}),
    ] {
        assert!(matches!(with(bad), Err(LoadError::Model(_))));
    }
    let doc = serde_json::json!({"format_version": 3, "workspace": {"settings": 5}});
    assert!(matches!(
        load_show(&doc.to_string()),
        Err(LoadError::Model(_))
    ));
    let doc = serde_json::json!({"format_version": 3, "workspace": 5});
    assert!(matches!(
        load_show(&doc.to_string()),
        Err(LoadError::Model(_))
    ));
    let doc = serde_json::json!({"format_version": 3});
    assert!(matches!(
        load_show(&doc.to_string()),
        Err(LoadError::Model(_))
    ));
    assert!(matches!(
        migrate(serde_json::json!([1]), 3),
        Err(LoadError::Migration { from: 3, .. })
    ));
}

#[test]
fn v0_fixture_migrates_to_current() {
    let loaded = load_show(V0_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    let ws = loaded.workspace;
    assert_eq!(ws.name, "Old Show");
    assert_eq!(ws.cue_lists.len(), 1);
    assert_eq!(ws.cue_lists[0].name, "Main");
    assert_eq!(ws.cue_lists[0].cues[0].name, "Welcome");
    assert!(
        save_show(&ws)
            .unwrap()
            .starts_with(&format!("{{\n  \"format_version\": {FORMAT_VERSION},"))
    );
}

fn cue_named<'a>(ws: &'a Workspace, name: &str) -> &'a Cue {
    let mut found = None;
    for list in &ws.cue_lists {
        walk(&list.cues, &mut |cue| {
            if cue.name == name {
                found = Some(cue);
            }
        });
    }
    found.unwrap()
}

/// v1 had no second-trigger settings: every cue, at every depth, gets the defaults, and
/// apart from them the show is the current example's.
#[test]
fn v1_fixture_migrates_with_default_second_triggers() {
    let loaded = load_show(V1_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed(), delays_removed()]);
    let mut ws = loaded.workspace;
    let mut count = 0;
    for list in &ws.cue_lists {
        walk(&list.cues, &mut |cue| {
            assert_eq!(cue.second_trigger, SecondTrigger::Nothing, "{}", cue.name);
            assert!(!cue.second_trigger_on_release, "{}", cue.name);
            count += 1;
        });
    }
    assert!(count > 20);
    // A child inside a group was reached too.
    assert_eq!(
        cue_named(&ws, "Thunder").second_trigger,
        SecondTrigger::Nothing
    );
    // The current example differs only in the settings it sets (and the v3 Devamp mode).
    let current = example_older();
    for list in &mut ws.cue_lists {
        for cue in &mut list.cues {
            let other = cue_named(&current, &cue.name);
            cue.second_trigger = other.second_trigger;
            cue.second_trigger_on_release = other.second_trigger_on_release;
        }
    }
    set_devamp_modes(&mut ws, DevampMode::LoopingCue);
    assert_eq!(ws, current);
}

fn set_devamp_modes(ws: &mut Workspace, mode: DevampMode) {
    fn walk_mut(cues: &mut [Cue], mode: DevampMode) {
        for cue in cues {
            match &mut cue.kind {
                CueKind::Devamp { devamp_mode, .. } => *devamp_mode = mode,
                CueKind::Group { children, .. } => walk_mut(children, mode),
                _ => {}
            }
        }
    }
    for list in &mut ws.cue_lists {
        walk_mut(&mut list.cues, mode);
    }
}

fn devamp_modes(ws: &Workspace) -> Vec<DevampMode> {
    let mut out = Vec::new();
    for list in &ws.cue_lists {
        walk(&list.cues, &mut |cue| {
            if let CueKind::Devamp { devamp_mode, .. } = cue.kind {
                out.push(devamp_mode);
            }
        });
    }
    out
}

/// v2 had one Devamp behaviour, leaving whatever loop was playing: every Devamp cue gets the
/// mode `current_slice` (QLab check D7), and apart from it the show is the current
/// example's.
#[test]
fn v2_fixture_migrates_with_devamp_mode_current_slice() {
    let loaded = load_show(V2_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed(), delays_removed()]);
    let mut ws = loaded.workspace;
    assert_eq!(devamp_modes(&ws), vec![DevampMode::CurrentSlice]);
    let current = example_older();
    assert_eq!(devamp_modes(&current), vec![DevampMode::LoopingCue]);
    set_devamp_modes(&mut ws, DevampMode::LoopingCue);
    assert_eq!(ws, current);
}

/// A Devamp cue nested in a group is reached, a `devamp_mode` a hand edit put in a v2 file
/// (which meant nothing then) is replaced, and anything not shaped like a cue is left to the
/// model parse.
#[test]
fn v2_migration_sets_the_mode_of_nested_and_hand_edited_devamp_cues() {
    let mut doc: serde_json::Value = serde_json::from_str(V2_EXAMPLE).unwrap();
    let mut nested = doc["workspace"]["cue_lists"][0]["cues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"]["type"] == "devamp")
        .unwrap()
        .clone();
    nested["id"] = "00000000-0000-0000-0000-0000000000f1".into();
    nested["number"] = serde_json::Value::Null;
    nested["kind"]["devamp_mode"] = "looping_cue".into();
    let group = doc["workspace"]["cue_lists"][0]["cues"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|c| c["kind"]["type"] == "group")
        .unwrap();
    group["kind"]["children"]
        .as_array_mut()
        .unwrap()
        .push(nested);
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(
        devamp_modes(&loaded.workspace),
        vec![DevampMode::CurrentSlice, DevampMode::CurrentSlice]
    );

    let not_a_cue = r#"{"format_version": 2, "workspace": {"cue_lists": [{"cues": [7, {"kind": {"type": "devamp", "children": [null]}}]}]}}"#;
    assert!(matches!(load_show(not_a_cue), Err(LoadError::Model(_))));
    let no_workspace = r#"{"format_version": 2, "workspace": 3}"#;
    assert!(matches!(
        load_show(no_workspace),
        Err(LoadError::Migration { from: 2, .. })
    ));
}

/// Before v3 a Fade aimed at a group set its children's levels; since v3 it moves them
/// (QLab check F2). A v2 show with such Fades loads unchanged, with one warning per Fade
/// (at any depth) for the user to check; a Fade of an audio cue, and a current file, get none.
#[test]
fn v2_fades_aimed_at_groups_are_pointed_out_on_load() {
    let mut doc: serde_json::Value = serde_json::from_str(V2_EXAMPLE).unwrap();
    let cues = doc["workspace"]["cue_lists"][0]["cues"]
        .as_array_mut()
        .unwrap();
    let mut audio_fade = cues
        .iter()
        .find(|c| c["kind"]["type"] == "fade")
        .unwrap()
        .clone();
    audio_fade["id"] = "00000000-0000-0000-0000-0000000000f2".into();
    audio_fade["number"] = serde_json::Value::Null;
    let mut nested = audio_fade.clone();
    nested["id"] = "00000000-0000-0000-0000-0000000000f1".into();
    nested["kind"]["target"] = "00000000-0000-0000-0000-000000000004".into();
    let top = cues
        .iter_mut()
        .find(|c| c["kind"]["type"] == "fade")
        .unwrap();
    top["kind"]["target"] = "00000000-0000-0000-0000-000000000004".into();
    let group = cues
        .iter_mut()
        .find(|c| c["kind"]["type"] == "group")
        .unwrap();
    let children = group["kind"]["children"].as_array_mut().unwrap();
    children.push(nested);
    children.push(audio_fade);
    let v2 = doc.to_string();
    let loaded = load_show(&v2).unwrap();
    let pointed: Vec<_> = loaded
        .warnings
        .iter()
        .map(|w| (w.severity, w.cue_id, w.kind.clone()))
        .collect();
    assert_eq!(
        pointed,
        vec![
            (
                Severity::Warning,
                Some(cue_id(3)),
                IssueKind::GroupFadeNowRelative
            ),
            (
                Severity::Warning,
                Some(cue_id(0xf1)),
                IssueKind::GroupFadeNowRelative
            ),
            (Severity::Warning, None, IssueKind::GlobalMasterRemoved),
            (Severity::Warning, None, IssueKind::OutputDelaysRemoved),
        ]
    );
    assert!(loaded.warnings[0].to_string().contains("relative"));
    // The Fades themselves are kept as they were.
    let fade = loaded.workspace.find_cue(cue_id(3)).unwrap();
    assert!(matches!(
        fade.kind,
        CueKind::Fade { target: Some(t), .. } if t == cue_id(4)
    ));
    // Saved as v3, the same show loads with no warning: the user has seen it.
    let again = load_show(&save_show(&loaded.workspace).unwrap()).unwrap();
    assert_eq!(again.warnings, vec![]);
    // The unchanged v2 example's only Fade targets an audio cue.
    assert_eq!(
        load_show(V2_EXAMPLE).unwrap().warnings,
        vec![master_removed(), delays_removed()]
    );
}

#[test]
fn devamp_mode_values_are_snake_case_and_required() {
    for (name, value) in [
        ("current_slice", DevampMode::CurrentSlice),
        ("looping_cue", DevampMode::LoopingCue),
    ] {
        assert_eq!(
            serde_json::to_string(&value).unwrap(),
            format!("\"{name}\"")
        );
    }
    let text = EXAMPLE.replacen("\"looping_cue\"", "\"looping_slice\"", 1);
    assert!(matches!(load_show(&text), Err(LoadError::Model(_))));
    // Missing keys are an error in the current version.
    let text = EXAMPLE.replacen(",\n              \"devamp_mode\": \"looping_cue\"", "", 1);
    assert_ne!(text, EXAMPLE);
    assert!(matches!(load_show(&text), Err(LoadError::Model(_))));
}

#[test]
fn golden_fixture_covers_second_trigger_settings() {
    let ws = load_show(EXAMPLE).unwrap().workspace;
    assert_eq!(
        cue_named(&ws, "Preshow music").second_trigger,
        SecondTrigger::Panic
    );
    assert_eq!(
        cue_named(&ws, "Walk-in playlist").second_trigger,
        SecondTrigger::PlayNext
    );
    let bell = cue_named(&ws, "Doorbell");
    assert_eq!(bell.second_trigger, SecondTrigger::HardStopAndRestart);
    assert!(bell.second_trigger_on_release);
}

/// A v1 reader ignored unknown keys, so second-trigger keys a hand edit put in a v1 file meant
/// nothing then and are replaced by the defaults; anything not shaped like a cue is left to the
/// model parse.
#[test]
fn v1_migration_overrides_hand_edited_second_trigger_keys() {
    let text = V1_EXAMPLE.replacen(
        "\"continue_mode\": \"do_not_continue\",",
        "\"continue_mode\": \"do_not_continue\", \"second_trigger\": \"stop\", \"second_trigger_on_release\": true,",
        1,
    );
    let ws = load_show(&text).unwrap().workspace;
    let first = &ws.cue_lists[0].cues[0];
    assert_eq!(first.second_trigger, SecondTrigger::Nothing);
    assert!(!first.second_trigger_on_release);

    let not_a_cue = r#"{"format_version": 1, "workspace": {"cue_lists": [{"cues": [7, {"kind": {"children": [null]}}]}]}}"#;
    assert!(matches!(load_show(not_a_cue), Err(LoadError::Model(_))));
    let no_workspace = r#"{"format_version": 1, "workspace": 3}"#;
    assert!(matches!(
        load_show(no_workspace),
        Err(LoadError::Migration { from: 1, .. })
    ));
}

/// A slice's play count is stored as a number (0: until devamped) or `"skip"`, the two apart;
/// the example holds all three and saves back to the same text. Anything else is refused as a
/// model error, never taken for one of them.
#[test]
fn play_counts_are_stored_as_a_number_or_skip_and_anything_else_is_refused() {
    for (text, value) in [
        ("3", PlayCount::from_stored(3)),
        ("1", PlayCount::ONCE),
        ("0", PlayCount::Endless),
        ("4294967295", PlayCount::from_stored(u32::MAX)),
        ("\"skip\"", PlayCount::Skip),
    ] {
        assert_eq!(serde_json::to_string(&value).unwrap(), text);
        assert_eq!(serde_json::from_str::<PlayCount>(text).unwrap(), value);
    }
    let loaded = load_show(EXAMPLE).unwrap().workspace;
    let mut counts = Vec::new();
    for list in &loaded.cue_lists {
        walk(&list.cues, &mut |cue| match &cue.kind {
            CueKind::Audio { slices, .. } => counts.extend(slices.iter().map(|m| m.play_count)),
            CueKind::Video { timing, .. } => {
                counts.extend(timing.slices.iter().map(|m| m.play_count));
            }
            _ => {}
        });
    }
    for state in [PlayCount::ONCE, PlayCount::Endless, PlayCount::Skip] {
        assert!(counts.contains(&state), "{state:?} in the example");
    }
    let skipped = "\"play_count\": \"skip\"";
    assert!(EXAMPLE.contains(skipped));
    assert!(save_show(&loaded).unwrap().contains(skipped));
    for bad in [
        "-1",
        "1.5",
        "1e3",
        "4294967296",
        "\"loop\"",
        "\"Skip\"",
        "\"\"",
        "null",
        "true",
        "[]",
        "{}",
    ] {
        assert!(serde_json::from_str::<PlayCount>(bad).is_err(), "{bad}");
        let text = EXAMPLE.replacen(skipped, &format!("\"play_count\": {bad}"), 1);
        assert!(
            matches!(load_show(&text), Err(LoadError::Model(_))),
            "{bad}"
        );
        let text = EXAMPLE.replacen(
            "\"last_slice_play_count\": 1",
            &format!("\"last_slice_play_count\": {bad}"),
            1,
        );
        assert!(
            matches!(load_show(&text), Err(LoadError::Model(_))),
            "{bad}"
        );
    }
}

#[test]
fn second_trigger_values_are_snake_case_and_unknown_ones_refused() {
    for (name, value) in [
        ("nothing", SecondTrigger::Nothing),
        ("panic", SecondTrigger::Panic),
        ("stop", SecondTrigger::Stop),
        ("hard_stop", SecondTrigger::HardStop),
        ("hard_stop_and_restart", SecondTrigger::HardStopAndRestart),
        ("devamp", SecondTrigger::Devamp),
        ("play_next", SecondTrigger::PlayNext),
        ("play_previous", SecondTrigger::PlayPrevious),
    ] {
        assert_eq!(
            serde_json::to_string(&value).unwrap(),
            format!("\"{name}\"")
        );
    }
    let text = EXAMPLE.replacen(
        "\"second_trigger\": \"panic\"",
        "\"second_trigger\": \"explode\"",
        1,
    );
    assert!(matches!(load_show(&text), Err(LoadError::Model(_))));
    // Missing keys are an error in the current version.
    let text = EXAMPLE.replacen("\"second_trigger\": \"panic\",", "", 1);
    assert!(matches!(load_show(&text), Err(LoadError::Model(_))));
}

#[test]
fn migration_step_failure_is_reported() {
    let err = load_show(r#"{"format_version": 0, "workspace": 7}"#).unwrap_err();
    assert!(matches!(err, LoadError::Migration { from: 0, .. }), "{err}");
}

#[test]
fn migrate_is_identity_from_current_version() {
    let doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    assert_eq!(migrate(doc.clone(), FORMAT_VERSION).unwrap(), doc);
}

#[test]
fn too_new_format_version_is_refused_naming_both_versions() {
    let text = EXAMPLE.replacen("\"format_version\": 9", "\"format_version\": 10", 1);
    let err = load_show(&text).unwrap_err();
    assert!(matches!(
        err,
        LoadError::TooNew {
            found: 10,
            supported: FORMAT_VERSION
        }
    ));
    let message = err.to_string();
    assert!(
        message.contains("10") && message.contains(&FORMAT_VERSION.to_string()),
        "{message}"
    );

    let huge = r#"{"format_version": 18446744073709551615, "workspace": {}}"#;
    assert!(matches!(load_show(huge), Err(LoadError::TooNew { .. })));
}

#[test]
fn missing_or_malformed_format_version_is_refused() {
    assert!(matches!(
        load_show(r#"{"workspace": {}}"#),
        Err(LoadError::MissingVersion)
    ));
    assert!(matches!(
        load_show(r#"{"format_version": null}"#),
        Err(LoadError::MissingVersion)
    ));
    assert!(matches!(
        load_show(r#"{"format_version": "1"}"#),
        Err(LoadError::Syntax(_))
    ));
    assert!(matches!(
        load_show(r#"{"format_version": -1}"#),
        Err(LoadError::Syntax(_))
    ));
}

#[test]
fn model_errors_name_the_problem() {
    let text = EXAMPLE.replacen("\"name\": \"Example Show\",", "", 1);
    let err = load_show(&text).unwrap_err();
    assert!(matches!(err, LoadError::Model(_)));
    assert!(err.to_string().contains("missing field `name`"), "{err}");
}

#[test]
fn garbage_is_an_error() {
    for text in [
        "",
        " ",
        "{",
        "}",
        "null",
        "[]",
        "42",
        "\"x\"",
        "{\"format_version\": 1}",
        "\u{0}\u{1}",
    ] {
        assert!(load_show(text).is_err(), "{text:?}");
    }
    let unknown_kind = EXAMPLE.replacen("\"type\": \"memo\"", "\"type\": \"laser\"", 1);
    assert!(matches!(load_show(&unknown_kind), Err(LoadError::Model(_))));
    let overflow = EXAMPLE.replacen("\"pre_wait\": 0.0", "\"pre_wait\": 1e400", 1);
    assert!(load_show(&overflow).is_err());
    let bad_port = EXAMPLE.replacen("\"port\": 53000", "\"port\": 70000", 1);
    assert!(matches!(load_show(&bad_port), Err(LoadError::Model(_))));
    let duplicate_field = EXAMPLE.replacen(
        "\"name\": \"Example Show\",",
        "\"name\": \"A\", \"name\": \"B\",",
        1,
    );
    assert!(load_show(&duplicate_field).is_err());
}

#[test]
fn every_truncation_is_an_error() {
    // The full text minus its trailing newline is still complete; everything shorter is not.
    let complete = EXAMPLE.trim_end();
    let ends: Vec<_> = complete.char_indices().map(|(end, _)| end).collect();
    on_every_processor(&ends, |&end| {
        assert!(
            load_show(&complete[..end]).is_err(),
            "prefix of {end} bytes loaded"
        );
    });
}

#[test]
fn oversized_input_is_refused_before_parsing() {
    let text = " ".repeat(MAX_SHOW_FILE_BYTES + 1);
    assert!(matches!(load_show(&text), Err(LoadError::TooLarge { .. })));
}

#[test]
fn deeply_nested_input_is_an_error_not_a_stack_overflow() {
    for open in ["[", "{\"a\":"] {
        let text = format!(
            "{{\"format_version\": 1, \"workspace\": {}",
            open.repeat(100_000)
        );
        assert!(matches!(load_show(&text), Err(LoadError::Syntax(_))));
    }
}

#[test]
fn unknown_fields_are_ignored() {
    let text = EXAMPLE
        .replacen("{\n", "{\n  \"future\": {\"deep\": [1, 2]},\n", 1)
        .replacen(
            "\"flagged\": true,",
            "\"flagged\": true, \"sparkle\": 3,",
            1,
        );
    let loaded = load_show(&text).unwrap();
    assert_eq!(loaded.workspace, load_show(EXAMPLE).unwrap().workspace);
}

#[test]
fn windows_absolute_paths_are_normalised_on_load() {
    let text = EXAMPLE
        .replacen("\"media/preshow.wav\"", r#""Door\\Slam.wav""#, 1)
        .replacen(
            "\"/Volumes/Show/sfx/thunder.aif\"",
            r#""C:\\Show\\sfx\\thunder.aif""#,
            1,
        )
        .replacen(
            "\"media/walkin/01.mp3\"",
            r#""\\\\server\\share\\01.mp3""#,
            1,
        );
    assert!(text.contains(r"Door\\Slam.wav"));
    let ws = load_show(&text).unwrap().workspace;
    let media = |n| match &ws.find_cue(cue_id(n)).unwrap().kind {
        CueKind::Audio { media, .. } => media.clone().unwrap(),
        _ => panic!("not audio"),
    };
    // A backslash is a legal macOS file-name character; only Windows-shaped paths convert.
    assert_eq!(media(2).as_str(), r"Door\Slam.wav");
    assert_eq!(media(11).as_str(), "C:/Show/sfx/thunder.aif");
    assert_eq!(media(21).as_str(), "//server/share/01.mp3");
    assert_eq!(MediaRef::new(r"a\b\c.wav").as_str(), r"a\b\c.wav");
    assert_eq!(MediaRef::new(r"d:\x.wav").as_str(), "d:/x.wav");
    assert_eq!(MediaRef::new(r"1:\x.wav").as_str(), r"1:\x.wav");
}

#[test]
fn byte_order_mark_and_crlf_line_endings_are_accepted() {
    let text = format!("\u{feff}{}", EXAMPLE.replace('\n', "\r\n"));
    assert_eq!(
        load_show(&text).unwrap().workspace,
        load_show(EXAMPLE).unwrap().workspace
    );
}

#[test]
fn save_refuses_a_workspace_that_would_not_load() {
    let mut memo = cue(1, CueKind::Memo);
    memo.pre_wait = f64::NAN; // JSON has no NaN; it would be written as null.
    let err = save_show(&workspace(vec![memo])).unwrap_err();
    assert!(
        matches!(err, SaveError::WouldNotLoad(LoadError::Model(_))),
        "{err}"
    );
}

// --- Round-trip property -------------------------------------------------------------------
//
// Numbers are mostly in range, sometimes any f64/f32 at all (NaN, infinities, huge, subnormal).
// The property: after `repair`, any workspace saves, loads back unchanged, and saves to the same
// bytes again; and repairing it a second time changes nothing.

fn num(in_range: std::ops::RangeInclusive<f64>) -> impl Strategy<Value = f64> {
    prop_oneof![3 => in_range, 1 => proptest::num::f64::ANY]
}

fn time() -> impl Strategy<Value = f64> {
    num(0.0..=MAX_TIME)
}

fn level() -> impl Strategy<Value = f64> {
    num(SILENCE_DB..=MAX_DB)
}

fn text() -> impl Strategy<Value = String> {
    "\\PC{0,12}|[\"\\\\/\n\t ]{0,4}"
}

fn target() -> impl Strategy<Value = Option<CueId>> {
    option::of((0u128..64).prop_map(cue_id))
}

fn curve() -> impl Strategy<Value = FadeCurve> {
    prop_oneof![
        Just(FadeCurve::Linear),
        Just(FadeCurve::EqualPower),
        Just(FadeCurve::SCurve),
        Just(FadeCurve::Logarithmic),
        Just(FadeCurve::Exponential),
    ]
}

fn curve_shape() -> impl Strategy<Value = CurveShape> {
    let kind = prop_oneof![
        Just(CurveType::SCurve),
        Just(CurveType::Custom),
        Just(CurveType::Parametric),
        Just(CurveType::Linear),
    ];
    // Distinct times inside (0, 1), sorted: a valid shape's points.
    let points = vec((1u32..999, 0u32..=1000), 0..6).prop_map(|mut ps| {
        ps.sort_by_key(|p| p.0);
        ps.dedup_by_key(|p| p.0);
        ps.into_iter()
            .map(|(t, v)| CurvePoint {
                t: f64::from(t) / 1000.0,
                v: f64::from(v) / 1000.0,
            })
            .collect()
    });
    (kind, 1u32..=10_000, points).prop_map(|(kind, p, points)| CurveShape {
        kind,
        parameter: f64::from(p) / 100.0,
        points,
    })
}

fn fade_cue_curve() -> impl Strategy<Value = FadeCueCurve> {
    let domain = prop_oneof![
        Just(AudioDomain::Slider),
        Just(AudioDomain::Decibel),
        Just(AudioDomain::Linear),
    ];
    (domain, curve_shape(), curve_shape()).prop_map(|(audio_domain, rising, falling)| {
        FadeCueCurve {
            audio_domain,
            rising,
            falling,
        }
    })
}

fn fade_spec() -> impl Strategy<Value = FadeSpec> {
    (time(), curve()).prop_map(|(duration, curve)| FadeSpec { duration, curve })
}

fn index() -> impl Strategy<Value = u32> {
    prop_oneof![4 => 0u32..4, 1 => 0u32..70]
}

fn crosspoint() -> impl Strategy<Value = Crosspoint> {
    (index(), index(), level(), any::<bool>()).prop_map(|(input, output, db, mute)| Crosspoint {
        input,
        output,
        db,
        mute,
    })
}

/// Any play count: a number of plays (0: until devamped) or a skipped slice.
fn play_count() -> impl Strategy<Value = PlayCount> {
    prop_oneof![
        3 => any::<u32>().prop_map(PlayCount::from_stored),
        1 => Just(PlayCount::Skip),
    ]
}

fn audio_kind() -> impl Strategy<Value = CueKind> {
    let outputs = vec(
        (level(), any::<bool>()).prop_map(|(db, mute)| CueOutput { db, mute }),
        0..5,
    );
    let levels = (
        level(),
        outputs,
        vec(crosspoint(), 0..3),
        vec(vec(index(), 0..3), 0..2),
        (vec(level(), 0..3), level(), vec(level(), 0..3)),
    )
        .prop_map(
            |(master_db, outputs, crosspoints, gangs, (input_db, trim_db, output_trim_db))| {
                CueLevels {
                    master_db,
                    outputs,
                    crosspoints,
                    gangs,
                    input_db,
                    trim_db,
                    output_trim_db,
                }
            },
        );
    let slices = vec(
        (time(), play_count()).prop_map(|(time, play_count)| SliceMarker { time, play_count }),
        0..4,
    );
    (
        option::of(text().prop_map(MediaRef::new)),
        (0u128..3).prop_map(patch_id),
        time(),
        option::of(time()),
        (fade_spec(), fade_spec()),
        slices,
        play_count(),
        levels,
        any::<bool>(),
    )
        .prop_map(
            |(
                media,
                patch,
                start_time,
                end_time,
                (fade_in, fade_out),
                slices,
                last,
                levels,
                preload,
            )| {
                CueKind::Audio {
                    fade_shape: None,
                    media,
                    patch,
                    start_time,
                    end_time,
                    fade_in,
                    fade_out,
                    slices,
                    last_slice_play_count: last,
                    levels: Box::new(levels),
                    preload,
                    rate: if preload { 1.5 } else { 1.0 },
                    preserve_pitch: preload,
                    effects: Default::default(),
                }
            },
        )
}

fn fade_kind() -> impl Strategy<Value = CueKind> {
    let crosspoint = (index(), index(), level()).prop_map(|(input, output, db)| FadeCrosspoint {
        input,
        output,
        db,
    });
    let levels = (
        option::of(level()),
        vec(option::of(level()), 0..4),
        vec(crosspoint, 0..3),
    )
        .prop_map(|(master_db, output_db, crosspoints)| FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db,
            output_db,
            crosspoints,
        });
    (
        target(),
        time(),
        fade_cue_curve(),
        levels,
        any::<bool>(),
        any::<bool>(),
        fade_geometry(),
    )
        .prop_map(
            |(target, duration, curve, levels, stop_target_when_done, relative, geometry)| {
                CueKind::Fade {
                    picture_effects: Default::default(),
                    target,
                    duration,
                    curve,
                    levels,
                    stop_target_when_done,
                    mode: if relative {
                        openlab_core::FadeMode::Relative
                    } else {
                        openlab_core::FadeMode::Absolute
                    },
                    geometry: Box::new(geometry),
                    path: Default::default(),
                    patch_levels: Default::default(),
                    rate: Box::new(FadeRate {
                        on: relative,
                        to: if relative { 2.5 } else { 1.0 },
                    }),
                    target_patch: None,
                    target_type: Default::default(),
                    effects: Default::default(),
                }
            },
        )
}

/// A Fade cue's picture values within their ranges, any ticked.
fn fade_geometry() -> impl Strategy<Value = openlab_core::FadeGeometry> {
    use openlab_core::Pair;
    let pair = |r: f64| (-r..=r, -r..=r).prop_map(|(x, y)| Pair { x, y });
    (
        vec(any::<bool>(), 5),
        0.0..=1.0f64,
        pair(65_536.0),
        pair(100.0),
        -360.0..=360.0f64,
    )
        .prop_map(|(ticks, opacity, translation, scale, rotation)| {
            openlab_core::FadeGeometry {
                fade_opacity: ticks[0],
                opacity,
                fade_translation: ticks[1],
                translation,
                fade_scale: ticks[2],
                scale,
                scale_locked: ticks[3],
                fade_rotation: ticks[4],
                rotation_type: if ticks[3] {
                    openlab_core::RotationType::Y
                } else {
                    openlab_core::RotationType::Orientation
                },
                orientation: openlab_core::Orientation::about_axis(openlab_core::Axis::X, rotation),
                rotation,
            }
        })
}

fn osc_arg() -> impl Strategy<Value = OscArg> {
    prop_oneof![
        any::<i32>().prop_map(|value| OscArg::Int { value }),
        prop_oneof![3 => -1.0e6f32..1.0e6, 1 => proptest::num::f32::ANY]
            .prop_map(|value| OscArg::Float { value }),
        text().prop_map(|value| OscArg::String { value }),
        any::<bool>().prop_map(|value| OscArg::Bool { value }),
    ]
}

fn leaf_kind() -> impl Strategy<Value = CueKind> {
    prop_oneof![
        audio_kind(),
        fade_kind(),
        target().prop_map(|target| CueKind::Start { target }),
        target().prop_map(|target| CueKind::Stop { target }),
        target().prop_map(|target| CueKind::Pause { target }),
        (target(), time()).prop_map(|(target, load_to_time)| CueKind::Load {
            target,
            load_to_time
        }),
        target().prop_map(|target| CueKind::Reset {
            target,
            target_patch: None,
            target_type: Default::default()
        }),
        (target(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(target, a, b, looping)| CueKind::Devamp {
                target,
                start_next_cue: a,
                stop_target_when_slice_ends: b,
                devamp_mode: if looping {
                    DevampMode::LoopingCue
                } else {
                    DevampMode::CurrentSlice
                },
            }
        ),
        target().prop_map(|target| CueKind::GoTo { target }),
        target().prop_map(|target| CueKind::Arm { target }),
        target().prop_map(|target| CueKind::Disarm { target }),
        time().prop_map(|duration| CueKind::Wait { duration }),
        Just(CueKind::Memo),
        ((0u128..3).prop_map(net_id), text(), vec(osc_arg(), 0..4)).prop_map(
            |(destination, address, args)| CueKind::Network {
                destination,
                address,
                args,
                send: Default::default(),
            }
        ),
    ]
}

fn group_mode() -> impl Strategy<Value = GroupMode> {
    prop_oneof![
        Just(GroupMode::Timeline),
        Just(GroupMode::StartFirstAndEnter),
        Just(GroupMode::StartFirstAndGoToNext),
        (any::<bool>(), any::<bool>())
            .prop_map(|(loop_, shuffle)| GroupMode::Playlist { loop_, shuffle }),
        Just(GroupMode::StartRandom),
    ]
}

fn crossfade_side() -> impl Strategy<Value = CrossfadeSide> {
    (
        any::<bool>(),
        0.0f64..0.5,
        0.5f64..=1.0,
        option::of(0.1f64..0.9),
    )
        .prop_map(|(linear, start, end, point)| {
            let mut side = CrossfadeSide {
                start,
                end: end.max(start + 0.001),
                ..CrossfadeSide::default()
            };
            if linear {
                side.shape.kind = CurveType::Linear;
            }
            side.shape.points = point.map(|t| CurvePoint { t, v: t }).into_iter().collect();
            side
        })
}

fn playlist_crossfade() -> impl Strategy<Value = PlaylistCrossfade> {
    prop_oneof![
        Just(PlaylistCrossfade::default()),
        (
            any::<bool>(),
            0.0f64..=100.0,
            crossfade_side(),
            crossfade_side()
        )
            .prop_map(|(on, duration, fade_out, fade_in)| PlaylistCrossfade {
                on,
                duration,
                fade_out,
                fade_in,
            }),
    ]
}

fn color() -> impl Strategy<Value = CueColor> {
    proptest::sample::select(CueColor::ALL.to_vec())
}

fn continue_mode() -> impl Strategy<Value = ContinueMode> {
    prop_oneof![
        Just(ContinueMode::DoNotContinue),
        Just(ContinueMode::AutoContinue),
        Just(ContinueMode::AutoFollow),
    ]
}

fn hotkey() -> impl Strategy<Value = Hotkey> {
    let modifiers = any::<[bool; 4]>().prop_map(|[shift, control, alt, command]| Modifiers {
        shift,
        control,
        alt,
        command,
    });
    // Some keys the v5 migration treats specially, so its property meets them.
    let special = proptest::sample::select(vec!["escape", "up", "down", "l", "p"]);
    let key = prop_oneof![3 => text(), 1 => special.prop_map(String::from)];
    (key, modifiers).prop_map(|(key, modifiers)| Hotkey { key, modifiers })
}

fn triggers() -> impl Strategy<Value = Triggers> {
    (option::of(hotkey()), any::<bool>(), wall_clock()).prop_map(
        |(hotkey, hotkey_enabled, wall_clock)| Triggers {
            midi: Default::default(),
            hotkey,
            hotkey_enabled,
            wall_clock,
            timecode: Default::default(),
        },
    )
}

/// In range: what a saved show holds (out-of-range times are the validation tests').
fn wall_clock() -> impl Strategy<Value = WallClockTrigger> {
    (
        any::<bool>(),
        0u8..24,
        0u8..60,
        0u8..60,
        1u8..128,
        any::<bool>(),
    )
        .prop_map(|(enabled, hours, minutes, seconds, days, twelve_hour)| {
            let days = Weekday::ALL
                .into_iter()
                .enumerate()
                .fold(Weekdays::NONE, |set, (i, d)| {
                    set.with(d, days & (1 << i) != 0)
                });
            WallClockTrigger {
                enabled,
                hours,
                minutes,
                seconds,
                days,
                twelve_hour,
            }
        })
}

/// A cue with id and number left for [`assign_ids`]; `number` is `Some` when it should get one.
fn second_trigger() -> impl Strategy<Value = SecondTrigger> {
    prop_oneof![
        Just(SecondTrigger::Nothing),
        Just(SecondTrigger::Panic),
        Just(SecondTrigger::Stop),
        Just(SecondTrigger::HardStop),
        Just(SecondTrigger::HardStopAndRestart),
        Just(SecondTrigger::Devamp),
        Just(SecondTrigger::PlayNext),
        Just(SecondTrigger::PlayPrevious),
    ]
}

fn fade_and_stop() -> impl Strategy<Value = FadeAndStopOthers> {
    let scope = proptest::sample::select(vec![
        OthersScope::Peers,
        OthersScope::List,
        OthersScope::All,
    ]);
    (any::<bool>(), scope, time()).prop_map(|(enabled, scope, duration)| FadeAndStopOthers {
        enabled,
        scope,
        duration,
    })
}

fn duck() -> impl Strategy<Value = DuckOthers> {
    (any::<bool>(), level(), time()).prop_map(|(enabled, db, duration)| DuckOthers {
        enabled,
        db,
        duration,
    })
}

fn with_common(kind: impl Strategy<Value = CueKind>) -> impl Strategy<Value = Cue> {
    (
        (option::of(Just(String::new())), text(), text()),
        (color(), color(), any::<bool>(), any::<bool>()),
        (any::<bool>(), any::<bool>()),
        (time(), time(), continue_mode(), triggers()),
        (second_trigger(), any::<bool>(), fade_and_stop(), duck()),
        kind,
    )
        .prop_map(
            |(
                (number, name, notes),
                (color, second_color, flagged, armed),
                (auto_load, skip_if_disarmed),
                (pre_wait, post_wait, continue_mode, triggers),
                (second_trigger, second_trigger_on_release, fade_and_stop_others, duck_others),
                kind,
            )| {
                Cue {
                    number,
                    name,
                    notes,
                    color,
                    second_color,
                    flagged,
                    armed,
                    auto_load,
                    skip_if_disarmed,
                    pre_wait,
                    post_wait,
                    continue_mode,
                    triggers,
                    second_trigger,
                    second_trigger_on_release,
                    fade_and_stop_others,
                    duck_others,
                    ..cue(0, kind)
                }
            },
        )
}

fn any_cue() -> impl Strategy<Value = Cue> {
    with_common(leaf_kind()).prop_recursive(4, 48, 4, |inner| {
        with_common(
            (group_mode(), playlist_crossfade(), vec(inner, 0..4)).prop_map(
                |(mode, crossfade, children)| CueKind::Group {
                    mode,
                    crossfade: Box::new(crossfade),
                    children,
                },
            ),
        )
    })
}

/// Unique ids; numbers are unique too, except that some cues share number "7" so the
/// duplicate-number repair is exercised.
fn assign_ids(cues: &mut [Cue], next: &mut u128) {
    for cue in cues {
        *next += 1;
        cue.id = cue_id(*next);
        if cue.number.is_some() {
            cue.number = Some(if next.is_multiple_of(5) {
                "7".into()
            } else {
                format!("n{next}")
            });
        }
        if let CueKind::Group { children, .. } = &mut cue.kind {
            assign_ids(children, next);
        }
    }
}

fn any_rights() -> impl Strategy<Value = OscRights> {
    (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(|(view, edit, control)| OscRights {
        view,
        edit,
        control,
    })
}

/// Tables of every shape, including ones repair must fix: Edit or Control without View, empty,
/// over-long and repeated passcodes (from a small pool, so repeats are common), more rows than
/// the limit, and text that is not digits.
fn any_access() -> impl Strategy<Value = OscAccess> {
    let passcode = prop_oneof![
        "[0-9]{1,4}",
        "[0-3]",
        text(),
        Just(String::new()),
        Just("9".repeat(MAX_OSC_PASSCODE_BYTES + 1)),
    ];
    let row =
        (passcode, any_rights()).prop_map(|(passcode, rights)| OscPasscode { passcode, rights });
    (any_rights(), vec(row, 0..24)).prop_map(|(no_passcode, passcodes)| OscAccess {
        no_passcode,
        passcodes,
    })
}

fn any_settings() -> impl Strategy<Value = WorkspaceSettings> {
    let hotkeys = vec(option::of(hotkey()), 19).prop_map(|keys| {
        let [
            go,
            pause_all,
            resume_all,
            load_selected,
            pause_resume_selected,
            preview_selected,
            panic_selected,
            edit_number,
            edit_name,
            edit_notes,
            edit_target,
            edit_pre_wait,
            edit_duration,
            edit_post_wait,
            cycle_continue,
            toggle_flag,
            cycle_target_type,
            audition_go,
            audition_preview,
        ] = <[Option<Hotkey>; 19]>::try_from(keys).unwrap();
        TransportHotkeys {
            go,
            pause_all,
            resume_all,
            load_selected,
            pause_resume_selected,
            preview_selected,
            panic_selected,
            edit_number,
            edit_name,
            edit_notes,
            edit_target,
            edit_pre_wait,
            edit_duration,
            edit_post_wait,
            cycle_continue,
            toggle_flag,
            cycle_target_type,
            audition_go,
            audition_preview,
        }
    });
    // Good addresses, repeats, dictionary ones and bad ones: repair drops all but the first of
    // each good one.
    let address = prop::option::of(prop::sample::select(vec![
        "/my/go", "/btn/7", "/btn/8", "/go", "bad", "/a//b", "/x y", "",
    ]));
    let osc_controls = vec(address, OscControlAction::ALL.len()).prop_map(|addresses| {
        let mut controls = OscControls::default();
        for (action, address) in OscControlAction::ALL.into_iter().zip(addresses) {
            *controls.slot_mut(action) = address.map(str::to_owned);
        }
        controls
    });
    (
        (num(0.0..=10.0), num(0.0..=60.0)),
        any_access(),
        hotkeys,
        osc_controls,
        (
            num(0.1..=10.0),
            (
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
            ),
        ),
    )
        .prop_map(
            |(
                (min_go_interval, panic_duration),
                osc_access,
                hotkeys,
                osc_controls,
                (
                    step,
                    (
                        new_cues_auto_load,
                        auto_number_new_cues,
                        lock_playhead,
                        go_needs_key_up,
                        osc_enabled,
                        copy_media_on_add,
                        log_osc_in,
                        log_osc_out,
                    ),
                ),
            )| {
                WorkspaceSettings {
                    midi_controls: Default::default(),
                    log_midi_in: false,
                    log_midi_out: false,
                    audition: openlab_core::AuditionOutputs::default(),
                    min_go_interval,
                    panic_duration,
                    osc_access,
                    // The levels above are anywhere in range, so the limits are the widest default.
                    output_max_db: 12.0,
                    output_min_db: -60.0,
                    hotkeys,
                    osc_controls,
                    auto_number_increment: step,
                    new_cues_auto_load,
                    auto_number_new_cues,
                    lock_playhead,
                    go_needs_key_up,
                    autosave: true,
                    backup_automatically: true,
                    backup_before_saving: true,
                    rotate_backups: true,
                    osc_port: 53000,
                    osc_text_port: 53535,
                    active_cues_newest_top: false,
                    osc_enabled,
                    copy_media_on_add,
                    log_osc_in,
                    log_osc_out,
                    cue_list_row_size: Default::default(),
                    cart_tile_size: Default::default(),
                    toolbox_order: Vec::new(),
                    open_cue: None,
                    open_cue_on: false,
                    close_cue: None,
                    close_cue_on: false,
                    cue_templates: Default::default(),
                }
            },
        )
}

type AnyPatch = (
    String,
    f64,
    Vec<PatchOutput>,
    Vec<PatchCrosspoint>,
    Vec<DeviceOutputLevel>,
);

/// Any patch, with crosspoints and device outputs in any order, repeated, and naming cue and
/// device outputs past what a patch can have (repair removes those).
fn any_patch() -> impl Strategy<Value = AnyPatch> {
    let output = (text(), level(), any::<bool>(), any::<bool>()).prop_map(
        |(name, level_db, mute, polarity_inverted)| PatchOutput {
            name,
            level_db,
            mute,
            polarity_inverted,
            chain: Default::default(),
        },
    );
    let crosspoint =
        (0u32..130, 0u32..66, level()).prop_map(|(output, device_output, db)| PatchCrosspoint {
            output,
            device_output,
            db,
        });
    let device_output = (0u32..66, level(), any::<bool>(), any::<bool>()).prop_map(
        |(device_output, level_db, mute, solo)| DeviceOutputLevel {
            device_output,
            level_db,
            mute,
            solo,
            chain: Default::default(),
        },
    );
    (
        text(),
        level(),
        vec(output, 0..5),
        vec(crosspoint, 0..8),
        vec(device_output, 0..4),
    )
}

fn any_workspace() -> impl Strategy<Value = Workspace> {
    let list = (text(), vec(any_cue(), 0..5));
    let network_patch = (text(), text(), any::<u16>(), any::<bool>());
    (
        text(),
        any_settings(),
        vec(list, 0..3),
        vec(any_patch(), 0..3),
        vec(network_patch, 0..3),
    )
        .prop_map(|(name, settings, lists, patches, network_patches)| {
            let mut ws = workspace(vec![]);
            ws.name = name;
            ws.settings = settings;
            let mut next = 0;
            ws.cue_lists = lists
                .into_iter()
                .enumerate()
                .map(|(i, (name, mut cues))| {
                    assign_ids(&mut cues, &mut next);
                    CueList {
                        number: None,
                        id: list_id(i as u128),
                        name,
                        cues,
                        timecode: Default::default(),
                        cart: None,
                        settings: Default::default(),
                    }
                })
                .collect();
            ws.patches = patches
                .into_iter()
                .enumerate()
                .map(
                    |(i, (name, master_db, outputs, crosspoints, device_outputs))| OutputPatch {
                        crosspoints,
                        device_outputs,
                        id: patch_id(i as u128),
                        name,
                        master_db,
                        outputs,
                    },
                )
                .collect();
            ws.network_patches = network_patches
                .into_iter()
                .enumerate()
                .map(|(i, (name, host, port, tcp))| NetworkPatch {
                    id: net_id(i as u128),
                    name,
                    host,
                    port,
                    protocol: if tcp {
                        NetworkProtocol::Tcp
                    } else {
                        NetworkProtocol::Udp
                    },
                    interface: None,
                    message: Default::default(),
                })
                .collect();
            ws
        })
}

proptest! {
    #[test]
    fn repaired_workspaces_save_and_load_back_unchanged(mut ws in any_workspace()) {
        repair(&mut ws);
        let repaired = ws.clone();
        repair(&mut ws);
        prop_assert_eq!(&ws, &repaired, "repair is not idempotent");
        let text = save_show(&ws).unwrap();
        let loaded = load_show(&text).unwrap();
        prop_assert_eq!(&loaded.workspace, &ws);
        prop_assert_eq!(save_show(&loaded.workspace).unwrap(), text);
    }

    /// Any workspace written as v1 (no second-trigger keys) loads as itself with the defaults
/// (and the v2 Devamp mode).
    #[test]
    fn v1_documents_migrate_to_default_second_triggers(mut ws in any_workspace()) {
        repair(&mut ws);
        let mut doc: serde_json::Value = serde_json::from_str(&save_show(&ws).unwrap()).unwrap();
        strip_second_triggers(&mut doc);
        // A v1 file has the single passcode field (none here), not the table.
        doc["workspace"]["settings"].as_object_mut().unwrap().remove("osc_access");
        ws.settings.osc_access = OscAccess::default();
        doc["format_version"] = 1.into();
        let loaded = load_show(&doc.to_string()).unwrap().workspace;
        for list in &mut ws.cue_lists {
            reset_second_triggers(&mut list.cues);
        }
        // The v2 -> v3 step gives every Devamp cue the v2 behaviour.
        set_devamp_modes(&mut ws, DevampMode::CurrentSlice);
        migrate_keys_to_v5(&mut ws);
        prop_assert_eq!(loaded, ws);
    }

    /// Any workspace with any single passcode, written as v3, loads with the table the passcode
    /// becomes, everything else as it was.
    #[test]
    fn v3_documents_migrate_their_passcode_into_the_table(
        mut ws in any_workspace(),
        passcode in option::of(text()),
    ) {
        repair(&mut ws);
        let doc = as_v3(&ws, &passcode);
        let loaded = load_show(&doc.to_string()).unwrap().workspace;
        ws.settings.osc_access = migrated_access(&passcode);
        migrate_keys_to_v5(&mut ws);
        repair(&mut ws);
        prop_assert_eq!(loaded, ws);
    }

    /// Any workspace written as v4 loads with its keys as the v4 -> v5 step makes them,
    /// everything else as it was.
    #[test]
    fn v4_documents_migrate_their_keys(mut ws in any_workspace()) {
        repair(&mut ws);
        let mut doc: serde_json::Value = serde_json::from_str(&save_show(&ws).unwrap()).unwrap();
        doc["format_version"] = 4.into();
        let loaded = load_show(&doc.to_string()).unwrap().workspace;
        migrate_keys_to_v5(&mut ws);
        prop_assert_eq!(loaded, ws);
    }
}

/// The oracle of the v4 -> v5 step, written from its rules: reserved transport keys
/// become none; Load Selected is L and Pause/Resume Selected P unless a cue hotkey or a kept
/// transport key is that chord.
fn migrate_keys_to_v5(ws: &mut Workspace) {
    let mut taken = Vec::new();
    for list in &ws.cue_lists {
        walk(&list.cues, &mut |cue| {
            taken.extend(cue.triggers.hotkey.clone())
        });
    }
    let keys = &mut ws.settings.hotkeys;
    for key in [&mut keys.go, &mut keys.pause_all, &mut keys.resume_all] {
        if key.as_ref().is_some_and(|k| {
            // An independent oracle of the v5 rule the v4 migration applies (not the stricter
            // rule of edits), written out so it does not share the code it checks.
            let m = k.modifiers;
            k.key == "escape"
                || (matches!(k.key.as_str(), "up" | "down") && !(m.command || m.control || m.alt))
        }) {
            *key = None;
        }
        taken.extend(key.clone());
    }
    let plain = |key: &str| Hotkey {
        key: key.into(),
        modifiers: Modifiers::default(),
    };
    keys.load_selected = Some(plain("l")).filter(|k| !taken.contains(k));
    keys.pause_resume_selected = Some(plain("p")).filter(|k| !taken.contains(k));
    // The v8 -> v9 step: Preview Selected V, Panic Selected S and the cue-editing keys unless a cue
    // hotkey or another key of the map is that chord.
    taken.extend(
        [
            &keys.go,
            &keys.pause_all,
            &keys.resume_all,
            &keys.load_selected,
            &keys.pause_resume_selected,
        ]
        .into_iter()
        .flatten()
        .cloned(),
    );
    keys.preview_selected = Some(plain("v")).filter(|k| !taken.contains(k));
    keys.panic_selected = Some(plain("s")).filter(|k| !taken.contains(k));
    keys.edit_number = Some(plain("n")).filter(|k| !taken.contains(k));
    keys.edit_name = Some(plain("q")).filter(|k| !taken.contains(k));
    keys.edit_notes = Some(plain("o")).filter(|k| !taken.contains(k));
    keys.edit_target = Some(plain("t")).filter(|k| !taken.contains(k));
    keys.edit_pre_wait = Some(plain("e")).filter(|k| !taken.contains(k));
    keys.edit_duration = Some(plain("d")).filter(|k| !taken.contains(k));
    keys.edit_post_wait = Some(plain("w")).filter(|k| !taken.contains(k));
    keys.cycle_continue = Some(plain("c")).filter(|k| !taken.contains(k));
    keys.toggle_flag = Some(plain("f")).filter(|k| !taken.contains(k));
    let option_t = Hotkey {
        key: "t".into(),
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    };
    keys.cycle_target_type = Some(option_t).filter(|k| !taken.contains(k));
    let option = |key: &str| Hotkey {
        key: key.into(),
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    };
    keys.audition_go = Some(option("space")).filter(|k| !taken.contains(k));
    keys.audition_preview = Some(option("v")).filter(|k| !taken.contains(k));
}

/// What a v3 file's `osc_passcode` becomes: none or empty is No Passcode with all rights
/// and an empty table; a passcode is one row with all rights and No Passcode with none.
fn migrated_access(passcode: &Option<String>) -> OscAccess {
    match passcode.as_deref() {
        None | Some("") => OscAccess::default(),
        Some(code) => OscAccess {
            no_passcode: OscRights::NONE,
            passcodes: vec![OscPasscode {
                passcode: code.to_owned(),
                rights: OscRights::ALL,
            }],
        },
    }
}

/// `ws` as a version 3 file with this passcode.
fn as_v3(ws: &Workspace, passcode: &Option<String>) -> serde_json::Value {
    let mut doc: serde_json::Value = serde_json::from_str(&save_show(ws).unwrap()).unwrap();
    let settings = doc["workspace"]["settings"].as_object_mut().unwrap();
    settings.remove("osc_access");
    settings.insert("osc_passcode".into(), serde_json::json!(passcode));
    doc["format_version"] = 3.into();
    doc
}

fn strip_second_triggers(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove("second_trigger");
            map.remove("second_trigger_on_release");
            map.values_mut().for_each(strip_second_triggers);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_second_triggers),
        _ => {}
    }
}

#[test]
fn a_show_with_too_many_slice_markers_loads_with_the_extras_removed() {
    let mut kind = audio();
    if let CueKind::Audio { slices, .. } = &mut kind {
        *slices = (1..=MAX_SLICE_MARKERS + 1)
            .map(|i| SliceMarker {
                time: i as f64,
                play_count: 1.into(),
            })
            .collect();
    }
    let text = save_show(&workspace(vec![cue(1, kind)])).unwrap();
    let loaded = load_show(&text).unwrap();
    assert_eq!(loaded.warnings.len(), 1);
    assert!(matches!(
        loaded.warnings[0].kind,
        IssueKind::TooManySlices { count: 1 }
    ));
    match &loaded.workspace.find_cue(cue_id(1)).unwrap().kind {
        CueKind::Audio { slices, .. } => assert_eq!(slices.len(), MAX_SLICE_MARKERS),
        _ => panic!("not audio"),
    }
}

fn reset_second_triggers(cues: &mut [Cue]) {
    for cue in cues {
        cue.second_trigger = SecondTrigger::Nothing;
        cue.second_trigger_on_release = false;
        if let CueKind::Group { children, .. } = &mut cue.kind {
            reset_second_triggers(children);
        }
    }
}

fn example_with_show_mode(value: serde_json::Value) -> String {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["show_mode"] = value;
    doc.to_string()
}

fn show_mode_unreadable() -> ValidationIssue {
    ValidationIssue {
        severity: Severity::Warning,
        cue_id: None,
        kind: IssueKind::ShowModeUnreadable,
    }
}

/// v8 added the workspace's `show_mode` (SM-01). A v7 file has none: it opens in Edit Mode with
/// no warning and is the current example when saved.
#[test]
fn v7_fixture_migrates_to_edit_mode() {
    let loaded = load_show(V7_EXAMPLE).unwrap();
    assert_eq!(loaded.warnings, vec![master_removed()]);
    assert!(!loaded.workspace.show_mode);
    assert_eq!(loaded.workspace, example_older());
    let migrated = migrate(serde_json::from_str(V7_EXAMPLE).unwrap(), 7).unwrap();
    assert_eq!(migrated["format_version"], FORMAT_VERSION);
    assert_eq!(
        save_show(&loaded.workspace).unwrap(),
        save_show(&example_older()).unwrap()
    );
}

/// A v7 reader ignored unknown keys, so a `show_mode` in a v7 file was never the user's: it is
/// dropped rather than switching the show into Show Mode.
#[test]
fn a_show_mode_in_a_v7_file_is_not_read() {
    let mut doc: serde_json::Value = serde_json::from_str(V7_EXAMPLE).unwrap();
    doc["workspace"]["show_mode"] = true.into();
    let loaded = load_show(&doc.to_string()).unwrap();
    assert!(!loaded.workspace.show_mode);
    assert_eq!(loaded.warnings, vec![master_removed()]);
}

/// Saved in Show Mode, reopened in Show Mode; saved in Edit Mode, reopened in Edit Mode and the
/// file has no `show_mode` key at all.
#[test]
fn show_mode_round_trips_through_save_and_load() {
    let mut workspace = load_show(EXAMPLE).unwrap().workspace;
    workspace.show_mode = true;
    let text = save_show(&workspace).unwrap();
    assert!(text.contains("\"show_mode\": true"), "{text}");
    let loaded = load_show(&text).unwrap();
    assert!(loaded.workspace.show_mode);
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(loaded.workspace, workspace);

    workspace.show_mode = false;
    let text = save_show(&workspace).unwrap();
    assert!(!text.contains("show_mode"));
    assert!(!load_show(&text).unwrap().workspace.show_mode);
    assert_eq!(text, EXAMPLE);
}

/// A `show_mode` that is not a boolean is damage in an outside input: the show opens in Edit
/// Mode with one warning, never refused. `null` counts as absent.
#[test]
fn a_damaged_show_mode_opens_in_edit_mode_with_a_warning() {
    for bad in [
        serde_json::json!("true"),
        serde_json::json!(1),
        serde_json::json!(0.5),
        serde_json::json!([true]),
        serde_json::json!({"on": true}),
    ] {
        let loaded = load_show(&example_with_show_mode(bad.clone())).unwrap();
        assert!(!loaded.workspace.show_mode, "{bad}");
        assert_eq!(loaded.warnings, vec![show_mode_unreadable()], "{bad}");
        assert!(loaded.warnings[0].to_string().contains("Edit Mode"));
        // Saved again, the damage is gone.
        let text = save_show(&loaded.workspace).unwrap();
        assert_eq!(load_show(&text).unwrap().warnings, vec![]);
    }
    // Values a JSON tree cannot hold must not refuse the show either: text, not a Value.
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    for raw in ["1e999", "-1e999", deep.as_str()] {
        let text = EXAMPLE.replacen(
            "\"workspace\": {",
            &format!("\"workspace\": {{\n    \"show_mode\": {raw},"),
            1,
        );
        assert_ne!(text, EXAMPLE);
        let loaded = load_show(&text).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert!(!loaded.workspace.show_mode, "{raw}");
        assert_eq!(loaded.warnings, vec![show_mode_unreadable()], "{raw}");
    }
    let loaded = load_show(&example_with_show_mode(serde_json::Value::Null)).unwrap();
    assert!(!loaded.workspace.show_mode);
    assert_eq!(loaded.warnings, vec![]);
    let loaded = load_show(&example_with_show_mode(false.into())).unwrap();
    assert_eq!(loaded.warnings, vec![]);
}

/// v9 dropped the global master (QLab 5 has none) and added the workspace volume limits. The v8
/// example has a master of -2 dB: it opens with one warning that the master is gone, plays as its
/// cue and patch levels say (nothing is folded into them), its limits are at their defaults, and
/// saved, it is the current format with no trace of the master.
#[test]
fn v8_fixture_drops_the_global_master_with_one_warning_and_no_level_changes() {
    let loaded = load_show(V8_EXAMPLE).unwrap();
    assert_eq!(
        loaded.warnings.iter().map(|w| &w.kind).collect::<Vec<_>>(),
        vec![&IssueKind::GlobalMasterRemoved]
    );
    assert!(loaded.warnings[0].to_string().contains("global master"));
    assert_eq!(loaded.workspace, example_older());
    let settings = &loaded.workspace.settings;
    assert_eq!(
        (settings.output_max_db, settings.output_min_db),
        (12.0, -60.0)
    );
    let migrated = migrate(serde_json::from_str(V8_EXAMPLE).unwrap(), 8).unwrap();
    assert!(migrated["workspace"]["settings"].get("master_db").is_none());
    assert_eq!(migrated["format_version"], FORMAT_VERSION);
    let text = save_show(&loaded.workspace).unwrap();
    assert_eq!(text, save_show(&example_older()).unwrap());
    assert_eq!(load_show(&text).unwrap().warnings, vec![]);
}

/// Preview Selected and Panic Selected were fixed app keys V and S that yielded to a cue hotkey
/// or a workspace key on the chord: an older show keeps its cue hotkey (the new key is none) and
/// gets the key everywhere else.
#[test]
fn older_shows_keep_v_and_s_unless_a_cue_or_a_key_already_uses_the_chord() {
    let mut doc: serde_json::Value = serde_json::from_str(V8_EXAMPLE).unwrap();
    let keys = &mut doc["workspace"]["settings"]["hotkeys"];
    keys["resume_all"]["key"] = "s".into();
    let cue = &mut doc["workspace"]["cue_lists"][0]["cues"][0]["triggers"]["hotkey"];
    *cue = serde_json::json!({"key": "v", "modifiers": {
        "shift": false, "control": false, "alt": false, "command": false}});
    let keys = &load_show(&doc.to_string())
        .unwrap()
        .workspace
        .settings
        .hotkeys;
    assert_eq!(
        (&keys.preview_selected, &keys.panic_selected),
        (&None, &None)
    );
    // The fixture itself, with neither chord used, keeps both.
    let keys = &load_show(V8_EXAMPLE).unwrap().workspace.settings.hotkeys;
    assert_eq!(keys.preview_selected.as_ref().unwrap().key, "v");
    assert_eq!(keys.panic_selected.as_ref().unwrap().key, "s");
}

/// The cue-editing keys were fixed app keys too, and a cue hotkey on one fired: an older show
/// keeps that cue hotkey (the editing key is none) and gets QLab's default everywhere else.
#[test]
fn older_shows_get_the_cue_editing_keys_unless_a_cue_or_a_key_already_uses_the_chord() {
    let plain = |key: &str| Hotkey {
        key: key.into(),
        modifiers: Modifiers::default(),
    };
    let mut doc: serde_json::Value = serde_json::from_str(V8_EXAMPLE).unwrap();
    doc["workspace"]["settings"]["hotkeys"]["resume_all"]["key"] = "d".into();
    let cue = &mut doc["workspace"]["cue_lists"][0]["cues"][0]["triggers"]["hotkey"];
    *cue = serde_json::to_value(plain("n")).unwrap();
    let loaded = load_show(&doc.to_string()).unwrap();
    let keys = &loaded.workspace.settings.hotkeys;
    assert_eq!((&keys.edit_number, &keys.edit_duration), (&None, &None));
    for (name, key) in keys.slots() {
        let default = match name {
            "edit_name" => "q",
            "edit_notes" => "o",
            "edit_target" => "t",
            "edit_pre_wait" => "e",
            "edit_post_wait" => "w",
            "cycle_continue" => "c",
            "toggle_flag" => "f",
            _ => continue,
        };
        assert_eq!(key.as_ref(), Some(&plain(default)), "{name}");
    }
    // The cue still starts from N: no workspace key took it.
    assert_eq!(loaded.workspace.cues_with_hotkey(&plain("n")).len(), 1);
}

/// A v8 master of 0 dB was no master at all: nothing to warn about.
#[test]
fn a_v8_global_master_at_0_db_opens_with_no_warning() {
    let text = V8_EXAMPLE.replacen("\"master_db\": -2.0,", "\"master_db\": 0.0,", 1);
    assert_eq!(load_show(&text).unwrap().warnings, vec![]);
}

/// A limit a hand edit put out of range is brought back into it with a warning, and a level above
/// the maximum is put at it (the loudest the workspace allows), never left louder.
#[test]
fn loading_clamps_the_limits_and_every_level_to_the_maximum() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["settings"]["output_max_db"] = (-40.0).into();
    doc["workspace"]["settings"]["output_min_db"] = (-20.0).into();
    let loaded = load_show(&doc.to_string()).unwrap();
    let s = &loaded.workspace.settings;
    assert_eq!((s.output_max_db, s.output_min_db), (-30.0, -40.0));
    assert!(loaded.warnings.iter().any(|w| w.kind
        == IssueKind::InvalidValue {
            field: "settings.output_max_db"
        }));
    // The example's patch and cue levels at 0 dB are now above the maximum.
    assert!(loaded.workspace.patches[0].master_db <= -30.0);
    assert!(
        loaded.workspace.patches[0]
            .outputs
            .iter()
            .all(|o| o.level_db <= -30.0)
    );
    assert!(
        loaded
            .workspace
            .cues()
            .filter_map(|c| match &c.kind {
                CueKind::Audio { levels, .. } => Some(levels),
                _ => None,
            })
            .all(|l| l.master_db <= -30.0 && l.outputs.iter().all(|o| o.db <= -30.0))
    );
}

/// One rule for the whole file: a level at or below the minimum is silence from the moment it
/// opens, with one warning for all of them, so no later edit of something else silences it.
#[test]
fn loading_silences_levels_at_or_below_the_minimum_with_one_warning() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["patches"][0]["master_db"] = (-70.0).into();
    doc["workspace"]["patches"][0]["outputs"][0]["level_db"] = (-60.0).into();
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(
        loaded
            .warnings
            .iter()
            .map(|w| w.kind.clone())
            .collect::<Vec<_>>(),
        vec![IssueKind::LevelsBelowMinimum]
    );
    let patch = &loaded.workspace.patches[0];
    assert_eq!(patch.master_db, SILENCE_DB);
    assert_eq!(patch.outputs[0].level_db, SILENCE_DB);
    let text = save_show(&loaded.workspace).unwrap();
    assert_eq!(load_show(&text).unwrap().warnings, vec![]);
}

/// A Fade aimed at an Audio cue holds levels; aimed at a Group, changes in dB that the limits do
/// not touch. Aimed anywhere else (nothing yet) it counts as levels: it cannot end up louder.
#[test]
fn loading_clamps_a_fade_unless_it_is_aimed_at_a_group() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["settings"]["output_max_db"] = (-3.0).into();
    let raw = load_show(EXAMPLE).unwrap().workspace;
    let audio = raw
        .cues()
        .find(|c| matches!(c.kind, CueKind::Audio { .. }))
        .unwrap()
        .id;
    let group = raw
        .cues()
        .find(|c| matches!(c.kind, CueKind::Group { .. }))
        .unwrap()
        .id;
    let fades = doc["workspace"]["cue_lists"][0]["cues"]
        .as_array_mut()
        .unwrap();
    let template = fades
        .iter()
        .find(|c| c["kind"]["type"] == "fade")
        .unwrap()
        .clone();
    for (n, target) in [
        ("a1", Some(audio.to_string())),
        ("a2", Some(group.to_string())),
        ("a3", None),
    ] {
        let mut fade = template.clone();
        fade["id"] = format!("00000000-0000-4000-8000-0000000000{n}").into();
        fade["number"] = serde_json::Value::Null;
        fade["kind"]["target"] = target.into();
        fade["kind"]["levels"]["master_db"] = 6.0.into();
        fades.push(fade);
    }
    let loaded = load_show(&doc.to_string()).unwrap();
    let master = |n: &str| {
        let id = serde_json::from_value(format!("00000000-0000-4000-8000-0000000000{n}").into())
            .unwrap();
        match &loaded.workspace.find_cue(id).unwrap().kind {
            CueKind::Fade { levels, .. } => levels.master_db,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(master("a1"), Some(-3.0), "aimed at an Audio cue");
    assert_eq!(master("a2"), Some(6.0), "aimed at a Group: a change in dB");
    assert_eq!(master("a3"), Some(-3.0), "aimed at nothing");
}

/// The twenty cue colours and none, each stored under its own name, round-trip through a save
/// (QLab 5.2's eight basic and twelve extended colours, manual p. 127).
#[test]
fn every_cue_colour_and_second_colour_round_trips() {
    let names: Vec<String> = CueColor::ALL
        .iter()
        .map(|c| {
            serde_json::to_value(c)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(names.len(), 21);
    assert_eq!(names[0], "none");
    let unique: std::collections::BTreeSet<&String> = names.iter().collect();
    assert_eq!(unique.len(), 21, "{names:?}");
    let cues = CueColor::ALL
        .iter()
        .zip(CueColor::ALL.iter().rev())
        .enumerate()
        .map(|(n, (color, second))| Cue {
            color: *color,
            second_color: *second,
            ..cue(n as u128 + 1, CueKind::Memo)
        })
        .collect();
    let ws = workspace(cues);
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert_eq!(loaded.workspace, ws);
    assert_eq!(loaded.warnings, vec![]);
}

/// A built-in fade's custom shape, its points and lock are saved and reopened unchanged, to the
/// byte (the example holds one too, `golden_fixture_is_in_canonical_form`).
#[test]
fn a_built_in_fade_custom_shape_is_saved_and_reopened_unchanged() {
    let shape = BuiltInFadeShape {
        rising: CurveShape {
            kind: CurveType::Custom,
            parameter: 1.0,
            points: vec![
                CurvePoint { t: 0.1, v: 0.45 },
                CurvePoint { t: 0.62, v: 0.875 },
            ],
        },
        falling: CurveShape {
            kind: CurveType::Linear,
            parameter: 1.0,
            points: vec![CurvePoint {
                t: 1.0 / 3.0,
                v: 0.2,
            }],
        },
        lock: false,
    };
    let mut c = sound(1);
    if let CueKind::Audio {
        fade_in,
        fade_out,
        fade_shape,
        ..
    } = &mut c.kind
    {
        fade_in.duration = 1.5;
        fade_out.duration = 2.0;
        *fade_shape = Some(Box::new(shape.clone()));
    }
    let ws = workspace(vec![c]);
    let text = save_show(&ws).unwrap();
    let loaded = load_show(&text).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(loaded.workspace, ws);
    assert_eq!(save_show(&loaded.workspace).unwrap(), text);
    let CueKind::Audio { fade_shape, .. } = &loaded.workspace.find_cue(cue_id(1)).unwrap().kind
    else {
        panic!("not audio");
    };
    assert_eq!(fade_shape.as_deref(), Some(&shape));
}

/// The Basics and Triggers keys are optional in a file: a cue without them loads with the
/// second colour off, auto-load and skip off and its hotkey trigger on, and the settings with
/// "new cues auto-load" off. A cue's OSC trigger address (openLab had one; QLab 5 does not) is
/// an unknown key now and is dropped.
#[test]
fn a_file_without_the_basics_and_triggers_keys_loads_with_their_defaults() {
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    let cue = &mut doc["workspace"]["cue_lists"][0]["cues"][0];
    for key in ["second_color", "auto_load", "skip_if_disarmed"] {
        cue.as_object_mut().unwrap().remove(key).unwrap();
    }
    let triggers = cue["triggers"].as_object_mut().unwrap();
    triggers.remove("hotkey_enabled").unwrap();
    triggers.insert("osc".into(), "/lights/blackout".into());
    for key in [
        "new_cues_auto_load",
        "auto_number_new_cues",
        "lock_playhead",
        "go_needs_key_up",
        "autosave",
        "backup_automatically",
        "backup_before_saving",
        "rotate_backups",
        "osc_port",
        "osc_text_port",
        "active_cues_newest_top",
        "osc_enabled",
        "copy_media_on_add",
        "log_osc_in",
        "log_osc_out",
        "cue_list_row_size",
        "toolbox_order",
        "open_cue",
        "open_cue_on",
        "close_cue",
        "close_cue_on",
    ] {
        doc["workspace"]["settings"]
            .as_object_mut()
            .unwrap()
            .remove(key)
            .unwrap();
    }
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(loaded.workspace, load_show(EXAMPLE).unwrap().workspace);
    let first = &loaded.workspace.cue_lists[0].cues[0];
    assert_eq!(first.second_color, CueColor::None);
    assert!(!first.auto_load && !first.skip_if_disarmed);
    assert!(first.triggers.hotkey_enabled);
    assert!(!loaded.workspace.settings.new_cues_auto_load);
    // Auto-numbering, the playhead lock, OSC access and copying media into the show folder
    // are on in a file that never said.
    let settings = &loaded.workspace.settings;
    assert!(settings.auto_number_new_cues && settings.lock_playhead && settings.osc_enabled);
    assert!(settings.copy_media_on_add);
    assert!(!settings.go_needs_key_up);
    // Autosave, both kinds of backup and rotation are on, OSC listens on the app-wide port and
    // Active Cues puts the newest at the bottom in a file that never said.
    assert!(settings.autosave && settings.backup_automatically);
    assert!(settings.backup_before_saving && settings.rotate_backups);
    assert_eq!((settings.osc_port, settings.osc_text_port), (53000, 53535));
    assert!(!settings.active_cues_newest_top);
    // The show log records no OSC in or out until the operator asks (QLab starts with them off).
    assert!(!settings.log_osc_in && !settings.log_osc_out);
    assert_eq!(settings.cue_list_row_size, RowSize::Medium);
    assert!(settings.toolbox_order.is_empty());
    assert_eq!((settings.open_cue, settings.close_cue), (None, None));
    assert!(!settings.open_cue_on && !settings.close_cue_on);
}

/// The open and close cues are saved with the show and come back as set, an unticked row keeping
/// its cue. One naming a cue the file does not have loads cleared and off, and one ticked without
/// a cue loads off, each with a warning in plain words, so the app never holds a cue it cannot find.
#[test]
fn the_open_and_close_cues_are_saved_and_a_missing_one_loads_cleared_with_a_warning() {
    let mut loaded = load_show(EXAMPLE).unwrap();
    let first = loaded.workspace.cue_lists[0].cues[0].id;
    let s = &mut loaded.workspace.settings;
    (s.open_cue, s.open_cue_on) = (Some(first), true);
    (s.close_cue, s.close_cue_on) = (Some(first), false);
    let text = save_show(&loaded.workspace).unwrap();
    let again = load_show(&text).unwrap();
    assert_eq!(again.warnings, vec![]);
    let s = &again.workspace.settings;
    assert_eq!((s.open_cue, s.open_cue_on), (Some(first), true));
    assert_eq!((s.close_cue, s.close_cue_on), (Some(first), false));

    let mut doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    doc["workspace"]["settings"]["open_cue"] = "00000000-0000-0000-0000-00000000dead".into();
    doc["workspace"]["settings"]["close_cue"] = serde_json::Value::Null;
    doc["workspace"]["settings"]["close_cue_on"] = true.into();
    let bad = load_show(&doc.to_string()).unwrap();
    let s = &bad.workspace.settings;
    assert_eq!((s.open_cue, s.open_cue_on), (None, false));
    assert_eq!((s.close_cue, s.close_cue_on), (None, false));
    let words: Vec<String> = bad.warnings.iter().map(|w| w.to_string()).collect();
    assert_eq!(
        words,
        vec![
            "the open cue named a cue that is not in the workspace, so the open cue was turned \
             off and cleared; choose another in Workspace Settings",
            "the close cue was ticked without a cue, so it was turned off",
        ]
    );
    doc["workspace"]["settings"]["open_cue"] = 7.into();
    assert!(
        load_show(&doc.to_string()).is_err(),
        "a wrongly typed id refuses the file"
    );
}

/// The cue list's row size is saved with the show: each size comes back as saved, and a value
/// that is not one of the three refuses the file like any wrongly typed field.
#[test]
fn the_cue_list_row_size_is_saved_with_the_show() {
    for size in [RowSize::Small, RowSize::Medium, RowSize::Large] {
        let mut loaded = load_show(EXAMPLE).unwrap();
        loaded.workspace.settings.cue_list_row_size = size;
        let text = save_show(&loaded.workspace).unwrap();
        assert_eq!(
            load_show(&text)
                .unwrap()
                .workspace
                .settings
                .cue_list_row_size,
            size
        );
    }
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["settings"]["cue_list_row_size"] = "huge".into();
    assert!(matches!(
        load_show(&doc.to_string()),
        Err(LoadError::Model(_))
    ));
}

/// The Toolbox order is saved with the show and comes back as set; a damaged list (a repeat, a
/// malformed name) loads repaired with a warning, so a hand-edited file never stops the show.
#[test]
fn the_toolbox_order_is_saved_with_the_show_and_a_damaged_one_loads_repaired() {
    let mut loaded = load_show(EXAMPLE).unwrap();
    loaded.workspace.settings.toolbox_order = vec!["video".into(), "audio".into(), "go_to".into()];
    let text = save_show(&loaded.workspace).unwrap();
    let back = load_show(&text).unwrap();
    assert_eq!(back.warnings, vec![]);
    assert_eq!(
        back.workspace.settings.toolbox_order,
        vec!["video", "audio", "go_to"]
    );
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["settings"]["toolbox_order"] =
        serde_json::json!(["video", "video", "Bad Name", "audio"]);
    let repaired = load_show(&doc.to_string()).unwrap();
    assert_eq!(repaired.warnings.len(), 1);
    assert_eq!(
        repaired.workspace.settings.toolbox_order,
        vec!["video", "audio"]
    );
}

/// A value that is not one of the colours (or not a boolean) is refused like any wrongly typed
/// field: the file does not load, nothing panics.
#[test]
fn a_bad_basics_value_refuses_the_file() {
    for (key, bad) in [
        ("second_color", serde_json::json!("beige")),
        ("auto_load", serde_json::json!("yes")),
        ("skip_if_disarmed", serde_json::json!(1)),
    ] {
        let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        doc["workspace"]["cue_lists"][0]["cues"][0][key] = bad;
        assert!(
            matches!(load_show(&doc.to_string()), Err(LoadError::Model(_))),
            "{key}"
        );
    }
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["cue_lists"][0]["cues"][0]["triggers"]["hotkey_enabled"] = "on".into();
    assert!(matches!(
        load_show(&doc.to_string()),
        Err(LoadError::Model(_))
    ));
}

/// TRG-05 flow "Save, close, reopen": the wall-clock trigger comes back as saved; a cue whose
/// trigger is a new cue's writes no key and loads off.
#[test]
fn save_close_reopen_the_wall_clock_trigger_remains_set() {
    let loaded = load_show(EXAMPLE).unwrap();
    let cues = &loaded.workspace.cue_lists[0].cues;
    let preshow = &cues[1].triggers.wall_clock;
    assert!(preshow.enabled && preshow.twelve_hour);
    assert_eq!(preshow.second_of_day(), Some(19 * 3600 + 25 * 60));
    assert!(!preshow.days.contains(Weekday::Sunday) && !preshow.days.contains(Weekday::Monday));
    assert!(preshow.days.contains(Weekday::Saturday));
    assert_eq!(cues[0].triggers.wall_clock, WallClockTrigger::default());
    let text = save_show(&loaded.workspace).unwrap();
    assert_eq!(load_show(&text).unwrap().workspace, loaded.workspace);
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        doc["workspace"]["cue_lists"][0]["cues"][0]["triggers"]
            .get("wall_clock")
            .is_none()
    );
}

/// A wall-clock value of the wrong type or past what the field holds is refused like any other
/// wrongly typed field: the file does not load, nothing panics. Repeated days count once.
#[test]
fn a_bad_wall_clock_value_refuses_the_file_and_repeated_days_count_once() {
    for (key, bad) in [
        ("hours", serde_json::json!(300)),
        ("minutes", serde_json::json!(-1)),
        ("seconds", serde_json::json!(1.5)),
        ("enabled", serde_json::json!("yes")),
        ("days", serde_json::json!(["funday"])),
        ("days", serde_json::json!("monday")),
        ("twelve_hour", serde_json::json!(null)),
    ] {
        let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        doc["workspace"]["cue_lists"][0]["cues"][1]["triggers"]["wall_clock"][key] = bad;
        assert!(
            matches!(load_show(&doc.to_string()), Err(LoadError::Model(_))),
            "{key}"
        );
    }
    let mut doc: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    doc["workspace"]["cue_lists"][0]["cues"][1]["triggers"]["wall_clock"]["days"] =
        serde_json::json!(["friday", "monday", "friday"]);
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    let days = loaded.workspace.cue_lists[0].cues[1]
        .triggers
        .wall_clock
        .days;
    assert_eq!(
        Vec::<Weekday>::from(days),
        vec![Weekday::Monday, Weekday::Friday]
    );
}

#[test]
fn a_fade_curve_and_its_audio_domain_survive_save_and_load() {
    let curve = FadeCueCurve {
        audio_domain: AudioDomain::Decibel,
        rising: CurveShape {
            kind: CurveType::Custom,
            parameter: 1.0,
            points: vec![CurvePoint { t: 0.2, v: 0.5 }, CurvePoint { t: 0.7, v: 0.9 }],
        },
        falling: CurveShape {
            kind: CurveType::Parametric,
            parameter: 3.5,
            points: vec![CurvePoint { t: 0.4, v: 0.1 }],
        },
    };
    let mut ws = load_show(EXAMPLE).unwrap().workspace;
    let fade = ws
        .cue_lists
        .iter_mut()
        .flat_map(|l| l.cues.iter_mut())
        .find_map(|c| match &mut c.kind {
            CueKind::Fade { curve, .. } => Some(curve),
            _ => None,
        })
        .unwrap();
    *fade = curve.clone();
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.workspace, ws);
}

/// A `show_mode` nested far deeper than any show (a damaged or crafted file) is refused or read
/// as damage, never a crash: its raw text is checked apart from the model (RUSTSEC-2026-0650).
#[test]
fn a_show_mode_nested_too_deep_is_refused_without_a_crash() {
    let nested = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let text = EXAMPLE.replacen(
        "\"workspace\": {",
        &format!("\"workspace\": {{\"show_mode\": {nested},"),
        1,
    );
    assert_ne!(text, EXAMPLE, "the fixture's workspace key moved");
    if let Ok(loaded) = load_show(&text) {
        assert!(!loaded.workspace.show_mode);
    }
}

/// A workspace too large for its snapshot to reach the app (560 memos of 60 KiB of notes,
/// about 34 MiB, within the file limit) is refused by a save and an autosave as its open
/// refuses it: no file is written that would then not open.
#[test]
fn a_save_never_writes_a_file_its_open_would_refuse() {
    let mut ws = workspace((1..=560).map(|n| cue(n, CueKind::Memo)).collect());
    for c in &mut ws.cue_lists[0].cues {
        c.notes = "n".repeat(60 * 1024);
    }
    assert!(workspace_weight(&ws, MAX_WORKSPACE_WEIGHT).is_none());
    for saved in [
        save_show(&ws),
        save_recovery(&ws, Some("/shows/Big.openlab")),
    ] {
        match saved {
            Err(SaveError::WouldNotLoad(LoadError::TooLargeForApp { .. })) => {}
            Err(other) => panic!("refused for {other}"),
            Ok(text) => panic!(
                "saved {} bytes; its open: {:?}",
                text.len(),
                load_show(&text).err()
            ),
        }
    }
    ws.cue_lists[0].cues.truncate(400);
    assert!(load_show(&save_show(&ws).unwrap()).is_ok());
}

/// The length of `value` as pretty JSON, counted without building it.
fn pretty_len(value: &impl serde::Serialize) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer_pretty(&mut count, value).unwrap();
    count.0
}

/// `fades` Fade cues with a path of 1,000 points, inside 30 groups nested one in another: each
/// line of a point indented some 200 spaces in a pretty file.
fn deep_paths(fades: u128) -> Workspace {
    let points = (0..1000)
        .map(|n| Pair {
            x: f64::from(n),
            y: -f64::from(n),
        })
        .collect::<Vec<_>>();
    let mut inner: Vec<Cue> = (0..fades)
        .map(|n| {
            let mut c = cue(10_000 + n, fade(1));
            if let CueKind::Fade { path, .. } = &mut c.kind {
                path.points = points.clone();
            }
            c
        })
        .collect();
    for level in 0..30 {
        inner = vec![cue(1_000 + level, group(inner))];
    }
    inner.push(cue(1, audio()));
    workspace(inner)
}

/// A workspace well within its weight whose pretty show file would pass `MAX_SHOW_FILE_BYTES`
/// (deep groups indent every line, and a path has a line a number) is saved compact, in one
/// line, and loads back as it was; a save, an autosave and a backup can always be written. Its
/// compact file is no longer than its weight and an envelope, so every workspace the engine
/// keeps has a file that fits. A small one stays pretty.
#[test]
fn a_workspace_too_large_for_a_pretty_file_is_saved_compact() {
    let ws = deep_paths(90);
    let file_limit = MAX_SHOW_FILE_BYTES;
    assert!(pretty_len(&ws) > file_limit, "pretty {}", pretty_len(&ws));
    let weight = workspace_weight(&ws, MAX_WORKSPACE_WEIGHT).expect("within the weight");
    let path = "/Shows/Deep.openlab";
    for text in [
        save_show(&ws).unwrap(),
        save_recovery(&ws, Some(path)).unwrap(),
    ] {
        assert_eq!(text.lines().count(), 1, "compact");
        assert!(
            text.len() <= weight + 64 + path.len(),
            "{} > {weight}",
            text.len()
        );
        assert_eq!(load_show(&text).unwrap().workspace, ws);
    }
    let small = deep_paths(2);
    let pretty = save_show(&small).unwrap();
    assert!(pretty.lines().count() > 1000, "pretty");
    assert_eq!(load_show(&pretty).unwrap().workspace, small);
}

/// Show Mode is kept by the engine and written by a save (and in a snapshot's copy), not
/// edited: a workspace weighs the same either way, so a workspace at the limit saved in Show
/// Mode still opens.
#[test]
fn show_mode_leaves_a_workspace_weight_as_it_is() {
    let mut ws = workspace(vec![cue(1, CueKind::Memo)]);
    let off = workspace_weight(&ws, usize::MAX).unwrap();
    ws.show_mode = true;
    assert_eq!(workspace_weight(&ws, usize::MAX).unwrap(), off);
}

// ---- a playlist's crossfade ----------------------------------------------------------------

/// A show of one playlist, and the playlist's crossfade.
fn playlist_show(crossfade: PlaylistCrossfade) -> Workspace {
    let mode = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    workspace(vec![cue(
        1,
        CueKind::Group {
            mode,
            crossfade: Box::new(crossfade),
            children: vec![],
        },
    )])
}

fn crossfade_in(ws: &Workspace) -> &PlaylistCrossfade {
    match &ws.cue_lists[0].cues[0].kind {
        CueKind::Group { crossfade, .. } => crossfade,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_crossfade_is_written_only_when_it_differs_and_reads_back_the_same() {
    let plain = save_show(&playlist_show(PlaylistCrossfade::default())).unwrap();
    assert!(!plain.contains("crossfade"), "{plain}");
    let loaded = load_show(&plain).unwrap();
    assert_eq!(
        crossfade_in(&loaded.workspace),
        &PlaylistCrossfade::default()
    );

    // Off, but with a time of its own: kept.
    let mut set = PlaylistCrossfade {
        duration: 7.5,
        ..PlaylistCrossfade::default()
    };
    set.fade_in.end = 0.5;
    let ws = playlist_show(set.clone());
    let text = save_show(&ws).unwrap();
    let loaded = load_show(&text).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(crossfade_in(&loaded.workspace), &set);
    assert_eq!(save_show(&loaded.workspace).unwrap(), text);

    // A part left out of the key is that of a new group.
    let mut doc: serde_json::Value = serde_json::from_str(&plain).unwrap();
    doc["workspace"]["cue_lists"][0]["cues"][0]["kind"]["crossfade"] =
        serde_json::json!({ "on": true });
    let loaded = load_show(&doc.to_string()).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    let on = PlaylistCrossfade {
        on: true,
        ..PlaylistCrossfade::default()
    };
    assert_eq!(crossfade_in(&loaded.workspace), &on);
}

#[test]
fn a_bad_crossfade_opens_with_safe_values_and_a_warning_each() {
    let text = save_show(&playlist_show(PlaylistCrossfade::default())).unwrap();
    let mut doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    for (time, held) in [(-2.0, 0.0), (1.0e12, MAX_TIME)] {
        doc["workspace"]["cue_lists"][0]["cues"][0]["kind"]["crossfade"] = serde_json::json!({
            "on": true,
            "duration": time,
            "fade_out": { "start": 0.8, "end": 0.2 },
            "fade_in": {
                "shape": { "type": "custom", "parameter": 1.0, "points": [{ "t": 2.0, "v": 0.5 }] },
                "start": 0.0,
                "end": 3.0
            }
        });
        let loaded = load_show(&doc.to_string()).unwrap();
        let fields: Vec<_> = (loaded.warnings.iter())
            .filter_map(|w| match w.kind {
                IssueKind::InvalidValue { field } => Some(field),
                _ => None,
            })
            .collect();
        assert_eq!(
            fields,
            [
                "crossfade.duration",
                "crossfade.fade_out",
                "crossfade.fade_in"
            ]
        );
        let expected = PlaylistCrossfade {
            on: true,
            duration: held,
            ..PlaylistCrossfade::default()
        };
        assert_eq!(crossfade_in(&loaded.workspace), &expected);
        assert!(loaded.warnings[0].to_string().contains("crossfade time"));
        save_show(&loaded.workspace).unwrap();
    }
    // What a file cannot hold, a value made in memory can.
    for time in [f64::NAN, f64::INFINITY] {
        let mut crossfade = PlaylistCrossfade {
            duration: time,
            ..PlaylistCrossfade::default()
        };
        assert_eq!(crossfade.repair(), ["crossfade.duration"]);
        assert_eq!(crossfade.duration, 3.0);
    }
}
