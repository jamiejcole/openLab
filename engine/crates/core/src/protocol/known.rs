// SPDX-License-Identifier: GPL-3.0-or-later

//! How an app reads the engine's messages. A value this version does not know (a cue state, a kind of
//! warning or cue that a newer engine has) must not cost the message it is in: the rows, playheads and
//! times beside it would stand still while the show runs, and a snapshot lost so is asked for for ever.
//! [`decode_server_known`] leaves out that part alone. Everything else is [`decode_server`]'s, which
//! stays strict: what the show is played by, saved in or sent on with is never read this way.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::server::{
    CueMeter, CueProblems, CueStateEntry, DocumentState, LogEntry, OutputMeter, PatchLiveLevel,
    PatchLiveLevels, PlayheadEntry, PlaylistNextEntry, ProgressItem, RouteEntry, StageEntry,
    WaitProgress,
};
use super::wire::{CueMediaDuration, CueShownTimes, RuntimeChange, WireProblem, WireWarning};
use super::{ProtocolError, ServerMessage, decode_server};
use crate::cue::{Cue, CueKind};
use crate::effects::EffectCatalogue;
use crate::model::{
    CueId, CueListId, NetworkPatchId, PatchId, Workspace, WorkspaceId, WorkspaceSettings,
};

/// [`decode_server`], and what was left out of the message to read it, each in a few words for the log
/// (none for a message known whole). An upsert or delete of an unknown kind is not left out: the model
/// would be wrong without a word, and the change missed makes the client ask for a snapshot.
pub fn decode_server_known(text: &str) -> Result<(ServerMessage, Vec<String>), ProtocolError> {
    let error = match decode_server(text) {
        Ok(message) => return Ok((message, Vec::new())),
        Err(error @ ProtocolError::Malformed(_)) => error,
        Err(error) => return Err(error),
    };
    let Ok(mut value) = serde_json::from_str::<Value>(text) else {
        return Err(error);
    };
    let mut left = Vec::new();
    message(&mut value, &mut left);
    match serde_json::from_value(value) {
        Ok(message) if !left.is_empty() => Ok((message, left)),
        _ => Err(error),
    }
}

type Left = Vec<String>;

fn message(value: &mut Value, left: &mut Left) {
    let kind = value.get("type").and_then(Value::as_str).map(str::to_owned);
    match kind.as_deref() {
        Some("runtime") => changes(value, left),
        Some("progress") => {
            list::<ProgressItem>(value, "items", &[], left);
            list::<WaitProgress>(value, "waits", &[], left);
            for patch in items(value, "patches") {
                list::<PatchLiveLevel>(patch, "levels", &[], left);
            }
            list::<PatchLiveLevels>(value, "patches", &[], left);
        }
        Some("meters") => {
            list::<OutputMeter>(value, "outputs", &[], left);
            list::<CueMeter>(value, "cues", &[], left);
        }
        Some("warnings") => list::<WireWarning>(value, "warnings", &[], left),
        Some("document") => document(value, left),
        Some("welcome" | "snapshot") => {
            if let Some(shown) = value.get_mut("snapshot") {
                snapshot(shown, left);
            }
            part::<EffectCatalogue>(value, "effects", left);
        }
        Some("model_changed") => {
            for upsert in items(value, "upserts") {
                match upsert.get("type").and_then(Value::as_str) {
                    Some("cue") => {
                        if let Some(held) = upsert.get_mut("cue") {
                            cue(held, left);
                        }
                    }
                    Some("settings") => settings(upsert, left),
                    _ => {}
                }
            }
        }
        Some("video_outputs") => {
            list::<crate::stage_link::Display>(value, "displays", &[], left);
            list::<RouteEntry>(value, "routes", &["state", "mapping", "guide_colour"], left);
            list::<StageEntry>(value, "stages", &["grid_shade"], left);
        }
        Some("result") => {
            if let Some(data) = value.pointer_mut("/ok/data")
                && data.get("type").and_then(Value::as_str) == Some("log_tail")
            {
                list::<LogEntry>(data, "entries", &[], left);
            }
        }
        _ => {}
    }
}

fn changes(value: &mut Value, left: &mut Left) {
    for change in items(value, "changes") {
        problems(change, left);
    }
    let parts = ["reason", "problem", "format_seen"];
    list::<RuntimeChange>(value, "changes", &parts, left);
}

fn snapshot(value: &mut Value, left: &mut Left) {
    document(value, left);
    list::<CueStateEntry>(value, "cue_states", &["reason"], left);
    for entry in items(value, "problems") {
        problems(entry, left);
    }
    list::<CueProblems>(value, "problems", &[], left);
    list::<PlayheadEntry>(value, "playheads", &[], left);
    list::<PlaylistNextEntry>(value, "playlist_next", &[], left);
    list::<WireWarning>(value, "warnings", &[], left);
    list::<CueMediaDuration>(value, "media_durations", &["picture", "audio_file"], left);
    list::<CueShownTimes>(value, "shown_times", &[], left);
    if let Some(workspace) = value.get_mut("workspace") {
        settings(workspace, left);
        for list in items(workspace, "cue_lists") {
            for held in items(list, "cues") {
                cue(held, left);
            }
        }
    }
}

fn document(value: &mut Value, left: &mut Left) {
    if let Some(state) = value.get_mut("document") {
        without::<DocumentState>(state, &["undo_name", "redo_name"], left);
    }
}

/// A problem of an unknown kind is still a problem: its cue reads broken, as it is.
fn problems(value: &mut Value, left: &mut Left) {
    for problem in items(value, "problems") {
        if !reads::<WireProblem>(problem) {
            note(problem, left);
            *problem = json!({ "type": "started_broken" });
        }
    }
}

/// A cue keeps its place, name and number: what stands after it, and where GO goes, depend on it. Each
/// field that cannot be read is a blank cue's, so one of an unknown kind reads as a memo.
fn cue(value: &mut Value, left: &mut Left) {
    if reads::<Cue>(value) {
        return;
    }
    if let Some(kind) = value.get_mut("kind") {
        for child in items(kind, "children") {
            cue(child, left);
        }
        // One that holds cues goes on holding them, as a group that starts them together.
        if kind.get("children").is_some_and(Value::is_array) && !reads::<CueKind>(kind) {
            note(kind, left);
            let children = kind.get_mut("children").map(Value::take);
            *kind =
                json!({ "type": "group", "mode": { "type": "timeline" }, "children": children });
        }
    }
    let blank = crate::command::blank_cue(CueId(uuid::Uuid::nil()));
    fields::<Cue>(value, &blank, &["id"], left);
}

/// The `settings` of a workspace, each that cannot be read at a new workspace's.
fn settings(value: &mut Value, left: &mut Left) {
    let nil = uuid::Uuid::nil();
    let blank = Workspace::new_empty(
        WorkspaceId(nil),
        CueListId(nil),
        PatchId(nil),
        NetworkPatchId(nil),
    );
    if let Some(held) = value.get_mut("settings") {
        fields::<WorkspaceSettings>(held, &blank.settings, &[], left);
    }
}

/// Puts each field of `value` that cannot be read back to `blank`'s; not those in `keep`.
fn fields<T: DeserializeOwned + serde::Serialize>(
    value: &mut Value,
    blank: &T,
    keep: &[&str],
    left: &mut Left,
) {
    if reads::<T>(value) {
        return;
    }
    let (Some(held), Ok(Value::Object(blank))) =
        (value.as_object_mut(), serde_json::to_value(blank))
    else {
        return;
    };
    let names: Vec<String> = held.keys().cloned().collect();
    for name in names.iter().filter(|n| !keep.contains(&n.as_str())) {
        let Some(field) = held.get(name) else {
            continue;
        };
        let mut alone = blank.clone();
        alone.insert(name.clone(), field.clone());
        if reads::<T>(&Value::Object(alone)) {
            continue;
        }
        let said = field.get("type").and_then(Value::as_str);
        left.push(said.map_or_else(|| name.clone(), |kind| format!("{name} \"{kind}\"")));
        put_back(held, name, &blank);
    }
}

fn put_back(held: &mut Map<String, Value>, name: &str, blank: &Map<String, Value>) {
    match blank.get(name) {
        Some(new) => held.insert(name.to_owned(), new.clone()),
        None => held.remove(name),
    };
}

/// Leaves out each item of `value[key]` that is no `T`, or of one that is without some of its `parts`,
/// only those.
fn list<T: DeserializeOwned>(value: &mut Value, key: &str, parts: &[&str], left: &mut Left) {
    if let Some(all) = value.get_mut(key).and_then(Value::as_array_mut) {
        all.retain_mut(|item| {
            let known = without::<T>(item, parts, left);
            if !known {
                note(item, left);
            }
            known
        });
    }
}

/// Takes `parts` out of `value` until it reads as a `T`: the first that is enough by itself, else all.
/// `false`, and `value` as it was: that is not enough.
fn without<T: DeserializeOwned>(value: &mut Value, parts: &[&str], left: &mut Left) -> bool {
    if reads::<T>(value) {
        return true;
    }
    let singles = parts.iter().map(std::slice::from_ref);
    for some in singles.chain(std::iter::once(parts)) {
        let mut rest = value.clone();
        if let Some(object) = rest.as_object_mut() {
            object.retain(|key, _| !some.contains(&key.as_str()));
        }
        if reads::<T>(&rest) {
            for part in some {
                if let Some(gone) = value.get(*part) {
                    left.push(cut(format!("{part} {gone}")));
                }
            }
            *value = rest;
            return true;
        }
    }
    false
}

/// Takes `value[key]` out if it is no `T`.
fn part<T: DeserializeOwned>(value: &mut Value, key: &str, left: &mut Left) {
    if value.get(key).is_some_and(|held| !reads::<T>(held))
        && let Some(object) = value.as_object_mut()
    {
        object.remove(key);
        left.push(key.to_owned());
    }
}

fn items<'v>(value: &'v mut Value, key: &str) -> impl Iterator<Item = &'v mut Value> {
    let all = value.get_mut(key).and_then(Value::as_array_mut);
    all.into_iter().flatten()
}

fn reads<T: DeserializeOwned>(value: &Value) -> bool {
    T::deserialize(value).is_ok()
}

fn note(item: &Value, left: &mut Left) {
    // The names in it and not its ids, so the same one is told the same way each time.
    let words = ["type", "state", "wait", "level", "kind", "code"];
    let said: Vec<String> = (words.iter())
        .filter_map(|word| Some(format!("{word} {}", item.get(*word)?)))
        .collect();
    left.push(cut(said.join(", ")));
}

fn cut(text: String) -> String {
    super::cut_text(&text, super::MAX_PROBLEM_TEXT)
}
