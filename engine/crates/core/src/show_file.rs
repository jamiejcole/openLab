// SPDX-License-Identifier: GPL-3.0-or-later

//! The `.openlab` show file (NFR-40): versioned JSON, specified in `docs/file-format.md`.
//! Works on strings only; reading and writing files is the engine's job.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cue::{CueKind, Hotkey, Modifiers};
use crate::model::Workspace;
use crate::validate::{IssueKind, Severity, ValidationIssue, repair};

/// The format version this build writes, and the newest it reads.
pub const FORMAT_VERSION: u32 = 9;
/// Larger inputs are refused before parsing.
pub const MAX_SHOW_FILE_BYTES: usize = 64 * 1024 * 1024;

// A workspace within its weight has a compact show file within the limit, with room for its
// envelope and the longest show path an autosave names.
const _: () = assert!(crate::weight::MAX_WORKSPACE_WEIGHT + 1024 * 1024 < MAX_SHOW_FILE_BYTES);

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedShow {
    pub workspace: Workspace,
    /// Problems found and repaired, or left for the affected cues to show as broken.
    pub warnings: Vec<ValidationIssue>,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("show file is {size} bytes; the limit is {limit}")]
    TooLarge { size: usize, limit: usize },
    /// The workspace is too large for a snapshot of it to reach the app
    /// ([`crate::MAX_WORKSPACE_WEIGHT`]).
    #[error(
        "the show is too large to send to the app (its weight passes {limit} bytes); \
         its cues, notes and names hold too much"
    )]
    TooLargeForApp { limit: usize },
    #[error("not a valid show file: {0}")]
    Syntax(serde_json::Error),
    #[error("show file has no format_version")]
    MissingVersion,
    #[error(
        "show file format version {found} is newer than this openLab supports \
         (version {supported}); open it with a newer openLab"
    )]
    TooNew { found: u64, supported: u32 },
    #[error("cannot upgrade show file from format version {from}: {reason}")]
    Migration { from: u32, reason: String },
    #[error("show file content is invalid: {0}")]
    Model(serde_json::Error),
    #[error("show file refused: {}", join(.0))]
    Invalid(Vec<ValidationIssue>),
}

fn join(issues: &[ValidationIssue]) -> String {
    issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("could not serialise workspace: {0}")]
    Serialize(serde_json::Error),
    /// The workspace breaks an invariant (e.g. duplicate ids, a non-finite number), so the
    /// written file would be refused on load. Nothing should be written.
    #[error("workspace would not load back: {0}")]
    WouldNotLoad(LoadError),
}

#[derive(Deserialize)]
struct VersionProbe {
    format_version: Option<u64>,
}

/// Reads only the workspace's `show_mode`, to tell a damaged value from an absent one (the
/// model reads a damaged one as `false`). A file that is not shaped like this fails the model
/// parse with a better message, so a failure here is ignored.
#[derive(Deserialize)]
struct ModeProbe {
    workspace: ModeProbeWorkspace,
}

#[derive(Deserialize)]
struct ModeProbeWorkspace {
    #[serde(default)]
    show_mode: Option<Box<serde_json::value::RawValue>>,
}

/// Raw text again (see `bool_or_false`), so a value no tree can hold still counts as damage.
fn show_mode_damaged(text: &str) -> bool {
    serde_json::from_str::<ModeProbe>(text)
        .ok()
        .and_then(|p| p.workspace.show_mode)
        .is_some_and(|raw| !matches!(raw.get(), "true" | "false"))
}

/// Whether a file's key map has each audition key at all (the model fills an absent one in).
#[derive(Default, Deserialize)]
#[serde(default)]
struct AuditionKeysProbe {
    #[serde(deserialize_with = "present")]
    audition_go: bool,
    #[serde(deserialize_with = "present")]
    audition_preview: bool,
}

/// `true` for any value; an absent key keeps the default, `false`.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    serde::de::IgnoredAny::deserialize(d).map(|_| true)
}

fn audition_keys_in(text: &str) -> AuditionKeysProbe {
    #[derive(Deserialize)]
    struct File {
        workspace: Shell,
    }
    #[derive(Deserialize)]
    struct Shell {
        settings: Settings,
    }
    #[derive(Deserialize)]
    struct Settings {
        hotkeys: AuditionKeysProbe,
    }
    // A file not shaped like this fails the model parse, so a failure here does not matter.
    serde_json::from_str::<File>(text)
        .map(|file| file.workspace.settings.hotkeys)
        .unwrap_or_default()
}

/// A show saved before the audition keys existed gets their defaults, but never at the cost of
/// what it has: a default that is a cue's hotkey or another key of the map is left empty, or the
/// cue would no longer start by its key.
fn yield_audition_keys(workspace: &mut Workspace, in_file: &AuditionKeysProbe) {
    let taken = |name: &str, key: &Option<Hotkey>| {
        key.as_ref().is_some_and(|key| {
            let slots = workspace.settings.hotkeys.slots();
            let other = (slots.iter()).any(|(n, k)| *n != name && k.as_ref() == Some(key));
            other || (workspace.cues()).any(|cue| cue.triggers.hotkey.as_ref() == Some(key))
        })
    };
    let keys = &workspace.settings.hotkeys;
    let go = !in_file.audition_go && taken("audition_go", &keys.audition_go);
    let preview = !in_file.audition_preview && taken("audition_preview", &keys.audition_preview);
    let keys = &mut workspace.settings.hotkeys;
    if go {
        keys.audition_go = None;
    }
    if preview {
        keys.audition_preview = None;
    }
}

#[derive(Deserialize)]
struct ShowFileIn {
    workspace: Workspace,
}

#[derive(Serialize)]
struct ShowFileOut<'a> {
    format_version: u32,
    /// Autosaves only ([`save_recovery`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    show_path: Option<&'a str>,
    workspace: &'a Workspace,
}

/// Reads only the show path an autosave names ([`save_recovery`]).
#[derive(Deserialize)]
struct ShowPathProbe {
    #[serde(default)]
    show_path: Option<String>,
}

/// Parses, migrates to [`FORMAT_VERSION`] and validates a show file. Never panics.
pub fn load_show(text: &str) -> Result<LoadedShow, LoadError> {
    let loaded = read_show(text)?;
    // A file can hold more than one frame can carry to the app (it is pretty and its limit is
    // larger): an app could open it but never connect to it.
    if crate::weight::workspace_weight(&loaded.workspace, crate::weight::MAX_WORKSPACE_WEIGHT)
        .is_none()
    {
        return Err(LoadError::TooLargeForApp {
            limit: crate::weight::MAX_WORKSPACE_WEIGHT,
        });
    }
    Ok(loaded)
}

/// [`load_show`] but for the weight.
fn read_show(text: &str) -> Result<LoadedShow, LoadError> {
    if text.len() > MAX_SHOW_FILE_BYTES {
        return Err(LoadError::TooLarge {
            size: text.len(),
            limit: MAX_SHOW_FILE_BYTES,
        });
    }
    // Some Windows editors prepend a byte-order mark (NFR-32).
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // serde_json's recursion limit bounds nesting in every parse below.
    let probe: VersionProbe = serde_json::from_str(text).map_err(LoadError::Syntax)?;
    let version = probe.format_version.ok_or(LoadError::MissingVersion)?;
    let mut from = FORMAT_VERSION;
    let mut had_playhead_keys = false;
    let mut had_output_delays = false;
    let mut had_global_master = false;
    let mut had_bad_show_mode = false;
    let mut had_audition_keys = AuditionKeysProbe::default();
    let file: ShowFileIn = match u32::try_from(version) {
        // Parse straight from text so errors carry line and column.
        Ok(FORMAT_VERSION) => {
            had_bad_show_mode = show_mode_damaged(text);
            had_audition_keys = audition_keys_in(text);
            serde_json::from_str(text).map_err(LoadError::Model)?
        }
        Ok(old) if old < FORMAT_VERSION => {
            from = old;
            let value = serde_json::from_str(text).map_err(LoadError::Syntax)?;
            // Version 6 dropped the Next / Previous Cue keys and version 7 the patch output
            // delays: look at the document just before each step, to say so when a show had
            // its own. (A step to a version the file already has does nothing.)
            let v5 = migrate_to(value, old, 5)?;
            had_playhead_keys = old < 6 && custom_playhead_keys(&v5);
            let v6 = migrate_to(v5, old.max(5), 6)?;
            had_output_delays = output_delays(&v6);
            // Version 9 dropped the global master.
            let v8 = migrate_to(v6, old.max(6), 8)?;
            had_global_master = global_master_set(&v8);
            serde_json::from_value(migrate_to(v8, old.max(8), FORMAT_VERSION)?)
                .map_err(LoadError::Model)?
        }
        _ => {
            return Err(LoadError::TooNew {
                found: version,
                supported: FORMAT_VERSION,
            });
        }
    };
    let mut workspace = file.workspace;
    if from == FORMAT_VERSION {
        yield_audition_keys(&mut workspace, &had_audition_keys);
    }
    let mut issues = repair(&mut workspace);
    if from < 3 {
        issues.extend(group_fades_now_relative(&workspace));
    }
    if had_playhead_keys {
        issues.push(ValidationIssue {
            severity: Severity::Warning,
            cue_id: None,
            kind: IssueKind::PlayheadKeysRemoved,
        });
    }
    if had_global_master {
        issues.push(ValidationIssue {
            severity: Severity::Warning,
            cue_id: None,
            kind: IssueKind::GlobalMasterRemoved,
        });
    }
    if had_bad_show_mode {
        issues.push(ValidationIssue {
            severity: Severity::Warning,
            cue_id: None,
            kind: IssueKind::ShowModeUnreadable,
        });
    }
    if had_output_delays {
        issues.push(ValidationIssue {
            severity: Severity::Warning,
            cue_id: None,
            kind: IssueKind::OutputDelaysRemoved,
        });
    }
    if issues.iter().any(|issue| issue.severity == Severity::Error) {
        let errors = issues
            .into_iter()
            .filter(|i| i.severity == Severity::Error)
            .collect();
        return Err(LoadError::Invalid(errors));
    }
    Ok(LoadedShow {
        workspace,
        warnings: issues,
    })
}

/// Before v3 a Fade aimed at a group set each child's levels to its values; since v3 (QLab
/// check F2) it moves them by its values. No migration can keep the old meaning (it depends
/// on each child's level when the Fade runs), so every such Fade of an older file is pointed
/// out for the user to check. Iterative, so nesting depth cannot overflow the stack.
fn group_fades_now_relative(workspace: &Workspace) -> Vec<ValidationIssue> {
    let mut out = Vec::new();
    for cue in workspace.cues() {
        if let CueKind::Fade {
            target: Some(target),
            ..
        } = &cue.kind
            && matches!(
                workspace.find_cue(*target).map(|t| &t.kind),
                Some(CueKind::Group { .. })
            )
        {
            out.push(ValidationIssue {
                severity: Severity::Warning,
                cue_id: Some(cue.id),
                kind: IssueKind::GroupFadeNowRelative,
            });
        }
    }
    out
}

/// Serialises a workspace: pretty-printed (compact when that would pass [`MAX_SHOW_FILE_BYTES`]),
/// fields in a fixed order, trailing newline, so equal workspaces give byte-identical files.
/// Refuses a workspace whose file would not load back.
pub fn save_show(workspace: &Workspace) -> Result<String, SaveError> {
    show_text(workspace, None)
}

/// An autosave of `workspace`: a show file that also names the show file it belongs to (`None`
/// before the first save), since a recovery file's name holds only a hash of that path and a
/// restored workspace needs its folder to find its media. [`load_show`] ignores the key.
pub fn save_recovery(workspace: &Workspace, show_path: Option<&str>) -> Result<String, SaveError> {
    show_text(workspace, show_path)
}

/// The show path an autosave names ([`save_recovery`]), if it names one.
pub fn recovery_show_path(text: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    serde_json::from_str::<ShowPathProbe>(text).ok()?.show_path
}

fn show_text(workspace: &Workspace, show_path: Option<&str>) -> Result<String, SaveError> {
    let file = ShowFileOut {
        format_version: FORMAT_VERSION,
        show_path,
        workspace,
    };
    // Pretty, unless that would pass the file limit: deep groups and long arrays indent every
    // line. The compact text is never longer than the workspace's weight and a little, which
    // every workspace the engine keeps is within, so a save, autosave and backup can always be
    // written. Counted without building it (the counter's two more bytes a line only make it
    // choose compact sooner).
    let pretty = crate::weight::json_len(&file, true, MAX_SHOW_FILE_BYTES - 1).is_some();
    let mut text = if pretty {
        serde_json::to_string_pretty(&file)
    } else {
        serde_json::to_string(&file)
    }
    .map_err(SaveError::Serialize)?;
    text.push('\n');
    // Checked as its open checks it, the weight too: a save never writes a file that will not
    // open.
    load_show(&text).map_err(SaveError::WouldNotLoad)?;
    Ok(text)
}

/// Upgrades a parsed show file from format version `from` to [`FORMAT_VERSION`], one version
/// at a time. Each step is a pure function of the document.
pub fn migrate(document: Value, from: u32) -> Result<Value, LoadError> {
    migrate_to(document, from, FORMAT_VERSION)
}

/// [`migrate`] up to version `to` only.
fn migrate_to(mut document: Value, from: u32, to: u32) -> Result<Value, LoadError> {
    for version in from..to {
        document = match version {
            0 => v0_to_v1(document),
            1 => v1_to_v2(document),
            2 => v2_to_v3(document),
            3 => v3_to_v4(document),
            4 => v4_to_v5(document),
            5 => v5_to_v6(document),
            6 => v6_to_v7(document),
            7 => v7_to_v8(document),
            8 => v8_to_v9(document),
            _ => Err(format!("no upgrade step from version {version}")),
        }
        .map_err(|reason| LoadError::Migration {
            from: version,
            reason,
        })?;
    }
    Ok(document)
}

/// v0 was a pre-release development format; it called `cue_lists` `lists`. It exists so the
/// migration chain is exercised before the first real format change.
fn v0_to_v1(mut document: Value) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    let workspace = root
        .get_mut("workspace")
        .and_then(Value::as_object_mut)
        .ok_or("workspace is not an object")?;
    if let Some(lists) = workspace.remove("lists") {
        workspace.insert("cue_lists".into(), lists);
    }
    root.insert("format_version".into(), 1.into());
    Ok(document)
}

/// v2 added each cue's `second_trigger` and `second_trigger_on_release`. A v1 reader
/// ignored unknown keys, so every v1 cue meant the defaults: they are written over anything a
/// hand edit may have put there.
fn v1_to_v2(document: Value) -> Result<Value, String> {
    upgrade_cues(document, 2, |cue| {
        cue.insert("second_trigger".into(), "nothing".into());
        cue.insert("second_trigger_on_release".into(), false.into());
    })
}

/// v3 added each Devamp cue's `devamp_mode` (QLab check D7). A v2 Devamp cue left
/// whatever loop was playing, which is the mode `current_slice` ("Devamp currently looping
/// slice"); a v2 reader ignored unknown keys, so it is written over anything a hand edit put
/// there.
fn v2_to_v3(document: Value) -> Result<Value, String> {
    upgrade_cues(document, 3, |cue| {
        if let Some(Value::Object(kind)) = cue.get_mut("kind")
            && kind.get("type").and_then(Value::as_str) == Some("devamp")
        {
            kind.insert("devamp_mode".into(), "current_slice".into());
        }
    })
}

/// v4 replaced the single `osc_passcode` by the rights table `osc_access`. A passcode
/// becomes the one row of the table with all rights and No Passcode gets none, which is what the
/// show did (nothing without `/connect`, everything with it); no passcode (null or empty) becomes
/// No Passcode with all rights, an open show as before. A v3 reader ignored unknown keys, so a
/// hand-added `osc_access` is replaced. A document that is not shaped like this (no settings
/// object, a passcode that is not text) is left for the model parse to refuse, as the cue steps
/// do.
fn v3_to_v4(mut document: Value) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    if let Some(settings) = root
        .get_mut("workspace")
        .and_then(|w| w.get_mut("settings"))
        .and_then(Value::as_object_mut)
    {
        let all = serde_json::json!({ "view": true, "edit": true, "control": true });
        let none = serde_json::json!({ "view": false, "edit": false, "control": false });
        let access = match settings.get("osc_passcode") {
            None | Some(Value::Null) => Some(serde_json::json!({
                "no_passcode": all,
                "passcodes": [],
            })),
            Some(Value::String(code)) if code.is_empty() => Some(serde_json::json!({
                "no_passcode": all,
                "passcodes": [],
            })),
            Some(Value::String(code)) => Some(serde_json::json!({
                "no_passcode": none,
                "passcodes": [{ "passcode": code, "rights": all }],
            })),
            Some(_) => None,
        };
        if let Some(access) = access {
            settings.remove("osc_passcode");
            settings.insert("osc_access".into(), access);
        }
    }
    root.insert("format_version".into(), 4.into());
    Ok(document)
}

/// What v5 reserved: Esc and the Up / Down arrows without Command, Control or Option. Fixed at
/// that rule so the migration keeps a v4 file's Shift-Command-Down / Up (the v5 defaults); edits
/// since refuse every arrow chord (`is_reserved_key`).
fn was_reserved_in_v5(hotkey: &Hotkey) -> bool {
    let m = hotkey.modifiers;
    hotkey.key == "escape"
        || (matches!(hotkey.key.as_str(), "up" | "down") && !(m.command || m.control || m.alt))
}

/// v5 added the selected-cue keys to `settings.hotkeys` and made Esc and the bare Up /
/// Down arrows reserved (`is_reserved_key`). The result keeps what the app bound before:
/// - A transport key that is reserved becomes null. The app never bound one (Esc is its fixed
///   panic; bare Up / Down move the selection), and the v4 defaults were Esc for Stop All and
///   Down / Up for the playhead.
/// - Load Selected `L` and Pause/Resume Selected `P` were fixed app keys that yielded to a cue
///   hotkey or a transport key on the same chord: each becomes that key, or null where the app
///   gave it up, so no cue loses its hotkey to the new workspace key.
///
/// A v4 reader ignored unknown keys, so hand-added selected-cue keys are replaced. A document
/// that is not shaped like this is left for the model parse to refuse.
fn v4_to_v5(mut document: Value) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    root.insert("format_version".into(), 5.into());
    let mut taken = root.get("workspace").map(cue_hotkeys).unwrap_or_default();
    let Some(keys) = root
        .get_mut("workspace")
        .and_then(|w| w.get_mut("settings"))
        .and_then(|s| s.get_mut("hotkeys"))
        .and_then(Value::as_object_mut)
    else {
        return Ok(document);
    };
    let v4_fields = [
        "go",
        "pause_all",
        "resume_all",
        "playhead_next",
        "playhead_previous",
    ];
    for (_, value) in keys
        .iter_mut()
        .filter(|(k, _)| v4_fields.contains(&k.as_str()))
    {
        if let Ok(hotkey) = Hotkey::deserialize(&*value) {
            if was_reserved_in_v5(&hotkey) {
                *value = Value::Null;
            } else {
                taken.push(hotkey);
            }
        }
    }
    for (field, key) in [("load_selected", "l"), ("pause_resume_selected", "p")] {
        let hotkey = Hotkey {
            key: key.into(),
            modifiers: Modifiers::default(),
        };
        let value = if taken.contains(&hotkey) {
            Value::Null
        } else {
            serde_json::to_value(&hotkey).map_err(|e| e.to_string())?
        };
        keys.insert(field.into(), value);
    }
    Ok(document)
}

/// v6 removed `playhead_next` and `playhead_previous` from `settings.hotkeys`: QLab's key map has
/// no Next / Previous Cue action and takes no Up or Down arrow. Nothing else changes; a document
/// not shaped like this is left for the model parse to refuse.
fn v5_to_v6(mut document: Value) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    root.insert("format_version".into(), 6.into());
    if let Some(keys) = root
        .get_mut("workspace")
        .and_then(|w| w.get_mut("settings"))
        .and_then(|s| s.get_mut("hotkeys"))
        .and_then(Value::as_object_mut)
    {
        keys.remove("playhead_next");
        keys.remove("playhead_previous");
    }
    Ok(document)
}

/// v7 removed `delay_ms` from every patch output: QLab 5 has no per-output delay. Nothing else
/// changes; a document not shaped like this is left for the model parse to refuse.
fn v6_to_v7(mut document: Value) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    root.insert("format_version".into(), 7.into());
    let outputs = root
        .get_mut("workspace")
        .and_then(|w| w.get_mut("patches"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|p| p.get_mut("outputs").and_then(Value::as_array_mut))
        .flatten();
    for output in outputs.filter_map(Value::as_object_mut) {
        output.remove("delay_ms");
    }
    Ok(document)
}

/// v8 added the workspace's `show_mode` (SM-01). A v7 reader ignored unknown keys, so every v7
/// workspace was in Edit Mode: a hand-added value is removed, and the file opens in Edit Mode.
fn v7_to_v8(mut document: Value) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    root.insert("format_version".into(), 8.into());
    if let Some(workspace) = root.get_mut("workspace").and_then(Value::as_object_mut) {
        workspace.remove("show_mode");
    }
    Ok(document)
}

/// v9 removed `settings.master_db` (the global master: QLab 5 has none) and added the workspace
/// volume limits `settings.output_max_db` and `settings.output_min_db`, which start at QLab's
/// defaults (+12 and -60 dB). The master is dropped, not folded into the patches: the show plays
/// as its cue and patch levels say, and `load_show` warns when it was not 0 dB. A v8 reader
/// ignored unknown keys, so hand-added limits are replaced. A document not shaped like this is
/// left for the model parse to refuse.
fn v8_to_v9(mut document: Value) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    root.insert("format_version".into(), 9.into());
    if let Some(settings) = root
        .get_mut("workspace")
        .and_then(|w| w.get_mut("settings"))
        .and_then(Value::as_object_mut)
    {
        settings.remove("master_db");
        settings.insert("output_max_db".into(), crate::DEFAULT_OUTPUT_MAX_DB.into());
        settings.insert("output_min_db".into(), crate::DEFAULT_OUTPUT_MIN_DB.into());
    }
    add_v9_keys(&mut document)?;
    // A document not shaped like a workspace is left for the model parse to refuse.
    if !document.get("workspace").is_some_and(Value::is_object) {
        return Ok(document);
    }
    upgrade_cues(document, 9, fade_curve_object)
}

/// v9 also gave a Fade cue its rising and falling shapes and audio domain in place of one of the
/// standard curve names: a name becomes the shapes that sound the same where there are any (in
/// the linear domain, as every fade moved before), anything else the default curve.
fn fade_curve_object(cue: &mut serde_json::Map<String, Value>) {
    let Some(kind) = cue.get_mut("kind").and_then(Value::as_object_mut) else {
        return;
    };
    if kind.get("type").and_then(Value::as_str) != Some("fade") {
        return;
    }
    let Some(name) = kind.get("curve").and_then(Value::as_str) else {
        return;
    };
    let Ok(old) = crate::FadeCurve::deserialize(Value::from(name)) else {
        return;
    };
    if let Ok(value) = serde_json::to_value(crate::FadeCueCurve::like(old)) {
        kind.insert("curve".into(), value);
    }
}

/// v9 also added Preview Selected, Panic Selected and the cue-editing keys to `settings.hotkeys`
/// (QLab remaps them all). Older shows had them as the app's fixed keys, which yielded to a cue
/// hotkey or a workspace key on the same chord: each becomes that key, or null where the app gave
/// it up, so no cue loses its hotkey to the new workspace key. A reader that predates them ignored unknown keys, so
/// a hand-added value is replaced. A document without a key map is left for the model parse.
fn add_v9_keys(document: &mut Value) -> Result<(), String> {
    const ADDED_KEYS: [(&str, &str, bool); 14] = [
        ("preview_selected", "v", false),
        ("panic_selected", "s", false),
        ("edit_number", "n", false),
        ("edit_name", "q", false),
        ("edit_notes", "o", false),
        ("edit_target", "t", false),
        ("edit_pre_wait", "e", false),
        ("edit_duration", "d", false),
        ("edit_post_wait", "w", false),
        ("cycle_continue", "c", false),
        ("toggle_flag", "f", false),
        // Option-T.
        ("cycle_target_type", "t", true),
        // The audition keys, Option-Space and Option-V.
        ("audition_go", "space", true),
        ("audition_preview", "v", true),
    ];
    let mut taken = document
        .get("workspace")
        .map(cue_hotkeys)
        .unwrap_or_default();
    let Some(keys) = document
        .get_mut("workspace")
        .and_then(|w| w.get_mut("settings"))
        .and_then(|s| s.get_mut("hotkeys"))
        .and_then(Value::as_object_mut)
    else {
        return Ok(());
    };
    taken.extend(
        keys.iter()
            .filter(|(k, _)| !ADDED_KEYS.iter().any(|(field, ..)| field == k))
            .filter_map(|(_, v)| Hotkey::deserialize(v).ok()),
    );
    for (field, key, alt) in ADDED_KEYS {
        let hotkey = Hotkey {
            key: key.into(),
            modifiers: Modifiers {
                alt,
                ..Modifiers::default()
            },
        };
        let value = if taken.contains(&hotkey) {
            Value::Null
        } else {
            serde_json::to_value(&hotkey).map_err(|e| e.to_string())?
        };
        keys.insert(field.into(), value);
    }
    Ok(())
}

/// Whether a version-8 document had a global master other than 0 dB (a value that is not even a
/// number counts), which v9 drops.
fn global_master_set(v8: &Value) -> bool {
    v8.get("workspace")
        .and_then(|w| w.get("settings"))
        .and_then(|s| s.get("master_db"))
        .is_some_and(|m| m.as_f64() != Some(0.0))
}

/// Whether a version-6 document delayed any patch output: a `delay_ms` that is anything but 0
/// (a value that is not even a number counts), which v7 drops.
fn output_delays(v6: &Value) -> bool {
    v6.get("workspace")
        .and_then(|w| w.get("patches"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| p.get("outputs").and_then(Value::as_array))
        .flatten()
        .filter_map(|o| o.get("delay_ms"))
        .any(|d| d.as_f64() != Some(0.0))
}

/// Whether a version-5 document's Next / Previous Cue keys held anything but v5's defaults
/// (Shift-Command-Down / Up) or none: a key the user chose, which v6 drops.
fn custom_playhead_keys(v5: &Value) -> bool {
    let keys = v5
        .get("workspace")
        .and_then(|w| w.get("settings"))
        .and_then(|s| s.get("hotkeys"));
    [("playhead_next", "down"), ("playhead_previous", "up")]
        .into_iter()
        .any(|(field, arrow)| {
            let Some(value) = keys.and_then(|k| k.get(field)).filter(|v| !v.is_null()) else {
                return false;
            };
            let default = Hotkey {
                key: arrow.into(),
                modifiers: Modifiers {
                    shift: true,
                    command: true,
                    ..Modifiers::default()
                },
            };
            Hotkey::deserialize(value).ok().as_ref() != Some(&default)
        })
}

/// The hotkeys of every cue of a workspace document that has a readable one, any depth.
/// Iterative, so deep nesting cannot overflow the stack.
fn cue_hotkeys(workspace: &Value) -> Vec<Hotkey> {
    let mut out = Vec::new();
    let mut stack: Vec<&Value> = Vec::new();
    if let Some(Value::Array(lists)) = workspace.get("cue_lists") {
        for list in lists {
            if let Some(Value::Array(cues)) = list.get("cues") {
                stack.extend(cues);
            }
        }
    }
    while let Some(cue) = stack.pop() {
        if let Some(hotkey) = cue
            .get("triggers")
            .and_then(|t| t.get("hotkey"))
            .and_then(|h| Hotkey::deserialize(h).ok())
        {
            out.push(hotkey);
        }
        if let Some(Value::Array(children)) = cue.get("kind").and_then(|k| k.get("children")) {
            stack.extend(children);
        }
    }
    out
}

/// Applies `upgrade` to every cue object of the document (any depth) and sets its
/// `format_version` to `to`. Iterative, so deep nesting cannot overflow the stack. Anything
/// that is not shaped like a cue is left for the model parse to refuse.
fn upgrade_cues(
    mut document: Value,
    to: u32,
    mut upgrade: impl FnMut(&mut serde_json::Map<String, Value>),
) -> Result<Value, String> {
    let root = document
        .as_object_mut()
        .ok_or("top level is not an object")?;
    let workspace = root
        .get_mut("workspace")
        .and_then(Value::as_object_mut)
        .ok_or("workspace is not an object")?;
    let mut stack: Vec<&mut Value> = Vec::new();
    if let Some(Value::Array(lists)) = workspace.get_mut("cue_lists") {
        for list in lists {
            if let Some(Value::Array(cues)) = list.get_mut("cues") {
                stack.extend(cues.iter_mut());
            }
        }
    }
    while let Some(cue) = stack.pop() {
        let Some(cue) = cue.as_object_mut() else {
            continue;
        };
        upgrade(cue);
        if let Some(Value::Array(children)) = cue
            .get_mut("kind")
            .and_then(|kind| kind.get_mut("children"))
        {
            stack.extend(children.iter_mut());
        }
    }
    root.insert("format_version".into(), to.into());
    Ok(document)
}
