// SPDX-License-Identifier: GPL-3.0-or-later

//! What the UI knows about cues beyond the model: the names it shows, what a new cue holds, where
//! cues go, and the command a typed value makes. Pure: no UI and no engine.

use std::borrow::Cow;
use std::collections::HashSet;

use openlab_core::protocol::{CueMediaDuration, MAX_CLIENT_FRAME_BYTES};
use openlab_core::{
    CartPosition, Command, ContinueMode, Crosspoint, Cue, CueContainer, CueId, CueKind, CueLevels,
    CueList, CueListId, CueOutput, CueProperty, DevampMode, DuckOthers, FadeAndStopOthers,
    FadeCurve, FadeLevels, FadeMode, FadeSpec, GroupMode, MAX_CHANNELS, MediaRef,
    NetworkMessageType, NetworkPatch, NetworkPatchId, NetworkProtocol, NumberAssignment, PatchId,
    PlayCount, Position, SecondTrigger, StageId, Target, TargetType, TimecodeRate, Triggers,
    VideoSound, Workspace,
};
use serde_json::Value;
use uuid::Uuid;

use crate::store::Store;
use crate::{strings, times};

/// The time a new Timecode cue starts and ends at: one and two hours, in frames of its rate.
const NEW_TIMECODE: (u32, u32) = (108_000, 216_000);

pub use openlab_core::{AUDIO_EXTENSIONS as AUDIO_FILES, VIDEO_EXTENSIONS as VIDEO_FILES};

// Names

/// The name every place shows for a cue: its own, its file's, else its kind and what it acts on.
/// Empty for none.
pub fn name<'s>(store: &'s Store, cue: &'s Cue) -> Cow<'s, str> {
    name_at(store, cue, 0)
}

fn name_at<'s>(store: &'s Store, cue: &'s Cue, depth: u8) -> Cow<'s, str> {
    let own = cue.display_name();
    if !own.is_empty() {
        return own;
    }
    match &cue.kind {
        CueKind::Wait { duration } => {
            return strings::wait_name(&times::running(*duration)).into();
        }
        CueKind::Network { address, send, .. } => {
            let raw = !message_type(store.workspace(), cue).is_osc();
            return if raw {
                openlab_core::text_cue_name(&send.text).into()
            } else {
                address.as_str().into()
            };
        }
        CueKind::Midi { message, .. } => return strings::midi_cue_name(message).into(),
        _ => {}
    }
    // A cue aimed at a patch is not named after the cue it keeps for when it is aimed at one again.
    let target = (cue.kind.cue_target())
        .filter(|_| depth < 8 && cue.kind.target_type().is_cue())
        .and_then(|id| store.target(id));
    match target {
        Some(target) => {
            let mut shown = match target {
                Target::Cue(target) => name_at(store, target, depth + 1),
                Target::List(list) => list.name.as_str().into(),
            };
            if let Some(target) = target.cue().filter(|_| shown.is_empty()) {
                shown = strings::kind(target.kind.type_name()).into();
            }
            let stops = matches!(
                cue.kind,
                CueKind::Fade {
                    stop_target_when_done: true,
                    ..
                }
            );
            strings::name_after_target(cue.kind.type_name(), stops, &shown).into()
        }
        None => "".into(),
    }
}

/// [`name`], or the kind's when that is empty.
pub fn label<'s>(store: &'s Store, cue: &'s Cue) -> Cow<'s, str> {
    let name = name(store, cue);
    if name.is_empty() {
        strings::kind(cue.kind.type_name()).into()
    } else {
        name
    }
}

/// "12 · Thunder", or the name alone.
pub fn title(store: &Store, cue: &Cue) -> String {
    match cue.number.as_deref().filter(|n| !n.is_empty()) {
        Some(number) => format!("{number} \u{b7} {}", label(store, cue)),
        None => label(store, cue).into_owned(),
    }
}

/// The name of a cue's target: a cue's [`label`], or a cue list's or cart's name.
pub fn target_label<'s>(store: &'s Store, target: Target<'s>) -> Cow<'s, str> {
    match target {
        Target::Cue(cue) => label(store, cue),
        Target::List(list) => list.name.as_str().into(),
    }
}

/// The number a cue's target is shown and typed by; none for a cue list or cart whose number a cue
/// has too, since typed it means the cue (Q1900): the list is shown by its name.
pub fn target_number<'s>(store: &'s Store, target: Target<'s>) -> Option<&'s str> {
    let number = target.number().filter(|n| !n.is_empty())?;
    let shared = || by_number(store.workspace(), number).is_some();
    (target.cue().is_some() || !shared()).then_some(number)
}

/// The first of `cues` with this number, each group's cues after it.
pub fn numbered<'c>(cues: &'c [Cue], number: &str) -> Option<&'c Cue> {
    cues.iter().find_map(|c| {
        if c.number.as_deref() == Some(number) {
            Some(c)
        } else {
            numbered(c.children(), number)
        }
    })
}

pub fn by_number<'s>(workspace: &'s Workspace, number: &str) -> Option<&'s Cue> {
    workspace
        .cue_lists
        .iter()
        .find_map(|l| numbered(&l.cues, number))
}

/// What a typed target number names: the cue that has it, else the cue list or cart (Q1900).
pub fn target_by_number<'s>(workspace: &'s Workspace, number: &str) -> Option<Target<'s>> {
    let lists = &workspace.cue_lists;
    let list = || lists.iter().find(|l| l.number.as_deref() == Some(number));
    let cue = by_number(workspace, number).map(Target::Cue);
    cue.or_else(|| list().map(Target::List))
}

// Durations

/// What a Network cue's patch sends; OSC for any other cue.
pub fn message_type(workspace: &Workspace, cue: &Cue) -> NetworkMessageType {
    match cue.kind {
        CueKind::Network { destination, .. } => workspace.network_message_type(destination),
        _ => NetworkMessageType::Osc,
    }
}

/// How long a cue takes when nothing stops it, as far as is known.
pub fn duration(workspace: &Workspace, cue: &Cue, media: Option<&CueMediaDuration>) -> Option<f64> {
    match &cue.kind {
        CueKind::Fade { duration, .. } | CueKind::Wait { duration } => Some(*duration),
        // Text and hex go out at once, whatever length is kept for an OSC patch.
        CueKind::Network { send, .. } => message_type(workspace, cue)
            .is_osc()
            .then_some(send.duration),
        // None plays until it is stopped.
        CueKind::Mic { duration, .. } => (*duration > 0.0).then_some(*duration),
        // A message sent once has no length; a fade has its own.
        CueKind::Midi { message, .. } => fades(message).then_some(message.duration),
        // One pass, for a cue that loops until it is devamped.
        CueKind::Audio { .. } => media.and_then(|m| m.duration.or(m.trimmed)),
        CueKind::Video { duration, .. } => {
            if is_movie(media) {
                media.and_then(|m| m.duration.or(m.trimmed))
            } else {
                *duration
            }
        }
        CueKind::Timecode {
            rate,
            start_frame,
            end_frame,
            ..
        } => end_frame.map(|end| rate.seconds_between(*start_frame, end)),
        _ => None,
    }
}

/// Whether a MIDI cue fades a value over a duration.
fn fades(message: &openlab_core::MidiCue) -> bool {
    message.message_type == openlab_core::MidiMessageType::Voice
        && message.command.fades()
        && message.fade
}

fn is_movie(media: Option<&CueMediaDuration>) -> bool {
    matches!(
        media.and_then(|m| m.picture.as_ref()),
        Some(openlab_core::video_probe::ProbeReport::Video { .. })
    )
}

/// Whether the cue's length is the operator's to type.
pub fn duration_is_typed(
    workspace: &Workspace,
    cue: &Cue,
    media: Option<&CueMediaDuration>,
) -> bool {
    match &cue.kind {
        CueKind::Midi { message, .. } => fades(message),
        CueKind::Wait { .. }
        | CueKind::Fade { .. }
        | CueKind::Mic { .. }
        | CueKind::Timecode { .. } => true,
        CueKind::Network { .. } => message_type(workspace, cue).is_osc(),
        CueKind::Video { .. } => !is_movie(media),
        _ => false,
    }
}

// New cues

fn fade(duration: f64) -> FadeSpec {
    FadeSpec {
        duration,
        curve: FadeCurve::Linear,
    }
}

/// Each file channel to the cue output of its own number, at 0 dB.
fn levels(outputs: usize) -> CueLevels {
    levels_from(outputs, MAX_CHANNELS)
}

/// [`levels`] for the first `inputs` channels only.
pub fn levels_from(outputs: usize, inputs: u32) -> CueLevels {
    let unity = CueOutput {
        db: 0.0,
        mute: false,
    };
    let n = u32::try_from(outputs)
        .unwrap_or(0)
        .min(MAX_CHANNELS)
        .min(inputs);
    CueLevels {
        master_db: 0.0,
        outputs: vec![unity; outputs],
        crosspoints: (0..n)
            .map(|i| Crosspoint {
                input: i,
                output: i,
                db: 0.0,
                mute: false,
            })
            .collect(),
        gangs: Vec::new(),
        input_db: Vec::new(),
        trim_db: 0.0,
        output_trim_db: Vec::new(),
    }
}

/// What a new cue of a type (one of [`openlab_core::CUE_TYPES`]) holds. `None`: the workspace has
/// no output patch, or no network patch, for it.
fn new_kind(kind: &str, workspace: &Workspace, network: Option<NetworkPatchId>) -> Option<CueKind> {
    let patch = workspace.patches.first();
    let stage: Option<StageId> = workspace.stages.first().map(|s| s.id);
    let outputs = patch.map_or(0, |p| p.outputs.len());
    let target = None;
    Some(match kind {
        "audio" => CueKind::Audio {
            media: None,
            patch: patch?.id,
            start_time: 0.0,
            end_time: None,
            fade_in: fade(0.0),
            fade_out: fade(0.0),
            fade_shape: None,
            slices: Vec::new(),
            last_slice_play_count: PlayCount::from_stored(1),
            levels: Box::new(levels(outputs)),
            preload: false,
            rate: 1.0,
            preserve_pitch: false,
            effects: Default::default(),
        },
        // The first input and output patches, one input from the first, until stopped (QLab 5
        // manual pp. 186-187), its input to cue output 1; with either patch missing it shows
        // broken until one is chosen.
        "mic" => CueKind::Mic {
            input_patch: workspace.input_patches.first().map(|p| p.id),
            channels: 1,
            first_channel: 1,
            patch: patch.map(|p| p.id),
            duration: 0.0,
            levels: Box::new(levels_from(outputs, 1)),
            effects: Default::default(),
        },
        "video" => CueKind::Video {
            picture: Default::default(),
            media: None,
            stage,
            duration: None,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Box::new(VideoSound {
                patch: patch.map(|p| p.id),
                levels: levels(outputs),
                audio_track: 0,
                clock: Default::default(),
                effects: Default::default(),
            }),
        },
        "text" => CueKind::Text {
            picture: Default::default(),
            stage,
            geometry: Default::default(),
            style: Default::default(),
        },
        "timecode" => CueKind::Timecode {
            patch: patch?.id,
            channel: 0,
            rate: TimecodeRate::default(),
            start_frame: NEW_TIMECODE.0,
            end_frame: Some(NEW_TIMECODE.1),
        },
        "group" => CueKind::Group {
            mode: GroupMode::Timeline,
            children: Vec::new(),
        },
        "memo" => CueKind::Memo,
        "wait" => CueKind::Wait { duration: 5.0 },
        "fade" => CueKind::Fade {
            picture_effects: Default::default(),
            target,
            duration: 3.0,
            curve: Default::default(),
            levels: FadeLevels {
                master_db: None,
                output_db: Vec::new(),
                crosspoints: Vec::new(),
                gangs: Box::default(),
                input_db: Box::default(),
            },
            stop_target_when_done: false,
            mode: FadeMode::Absolute,
            geometry: Default::default(),
            path: Default::default(),
            target_type: TargetType::Cue,
            target_patch: None,
            patch_levels: Default::default(),
            rate: Default::default(),
            effects: Default::default(),
        },
        "start" => CueKind::Start { target },
        "stop" => CueKind::Stop { target },
        "pause" => CueKind::Pause { target },
        "load" => CueKind::Load {
            target,
            load_to_time: 0.0,
        },
        "reset" => CueKind::Reset {
            target,
            target_type: TargetType::Cue,
            target_patch: None,
        },
        "devamp" => CueKind::Devamp {
            target,
            start_next_cue: false,
            stop_target_when_slice_ends: false,
            devamp_mode: DevampMode::default(),
        },
        "go_to" => CueKind::GoTo { target },
        "arm" => CueKind::Arm { target },
        "disarm" => CueKind::Disarm { target },
        "target" => CueKind::Target {
            target,
            new_target: None,
        },
        "network" => CueKind::Network {
            destination: network?,
            // Empty: the cue shows broken until it has a message, so nothing is sent by accident.
            address: String::new(),
            args: Vec::new(),
            send: Default::default(),
        },
        "midi" => CueKind::Midi {
            // A note on to the first MIDI patch; with none the cue shows broken until one is
            // chosen.
            patch: workspace.midi_patches.first().map(|p| p.id),
            message: Box::default(),
        },
        _ => return None,
    })
}

/// A new cue: from the workspace's template for its type if it has one, what of it is gone from
/// the workspace replaced.
pub fn new_cue(kind: &str, workspace: &Workspace, network: Option<NetworkPatchId>) -> Option<Cue> {
    let id = CueId(Uuid::new_v4());
    if let Some(template) = workspace.settings.cue_templates.get(kind) {
        let mut cue = template.clone();
        cue.id = id;
        cue.number = None;
        mend(&mut cue.kind, workspace, network)?;
        return Some(cue);
    }
    Some(Cue {
        id,
        number: None,
        name: String::new(),
        notes: String::new(),
        notes_runs: Vec::new(),
        color: openlab_core::CueColor::None,
        second_color: openlab_core::CueColor::None,
        flagged: false,
        armed: true,
        auto_load: false,
        skip_if_disarmed: false,
        pre_wait: 0.0,
        post_wait: 0.0,
        continue_mode: ContinueMode::DoNotContinue,
        triggers: Triggers {
            hotkey: None,
            hotkey_enabled: false,
            wall_clock: Default::default(),
            midi: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: FadeAndStopOthers::default(),
        duck_others: DuckOthers::default(),
        cart_position: None,
        kind: new_kind(kind, workspace, network)?,
    })
}

fn mend(kind: &mut CueKind, workspace: &Workspace, network: Option<NetworkPatchId>) -> Option<()> {
    let first: Option<PatchId> = workspace.patches.first().map(|p| p.id);
    let has = |id: &PatchId| workspace.patches.iter().any(|p| p.id == *id);
    let first_stage = workspace.stages.first().map(|s| s.id);
    let stage_gone =
        |id: &Option<StageId>| id.is_some_and(|id| !workspace.stages.iter().any(|s| s.id == id));
    match kind {
        CueKind::Audio { patch, .. } | CueKind::Timecode { patch, .. } if !has(patch) => {
            *patch = first?;
        }
        CueKind::Video { sound, stage, .. } => {
            if sound.patch.as_ref().is_some_and(|p| !has(p)) {
                sound.patch = first;
            }
            if stage_gone(stage) {
                *stage = first_stage;
            }
        }
        CueKind::Text { stage, .. } if stage_gone(stage) => *stage = first_stage,
        CueKind::Mic {
            input_patch, patch, ..
        } => {
            if patch.as_ref().is_some_and(|p| !has(p)) {
                *patch = first;
            }
            if input_patch.is_some_and(|p| !workspace.input_patches.iter().any(|i| i.id == p)) {
                *input_patch = workspace.input_patches.first().map(|p| p.id);
            }
        }
        CueKind::Midi { patch, .. }
            if patch.is_some_and(|p| !workspace.midi_patches.iter().any(|m| m.id == p)) =>
        {
            *patch = workspace.midi_patches.first().map(|p| p.id);
        }
        CueKind::Network { destination, .. }
            if !workspace
                .network_patches
                .iter()
                .any(|p| p.id == *destination) =>
        {
            *destination = network?;
        }
        _ => {}
    }
    if (kind.target()).is_some_and(|t| workspace.target(t).is_none()) {
        kind.set_target(None);
    }
    Some(())
}

/// The edit that adds a cue of type `kind`, and the new cue. `at`: where it was dropped; else it
/// goes after the last of `selected` (into it, when that is a group). A new group takes two or
/// more selected cues in; a cue that can act on the one selected cue starts out aimed at it.
/// In a cart it goes at the end, on `tile` when one is given, else on the first free tile the
/// engine finds; a cart holds no Group cue (QLab 5, manual p. 136; the engine refuses one too).
pub fn add(
    store: &Store,
    list: CueListId,
    selected: &[CueId],
    kind: &str,
    at: Option<Position>,
    tile: Option<CartPosition>,
) -> Result<(Command, CueId), &'static str> {
    let workspace = store.workspace();
    let cart = store.list(list).is_some_and(CueList::is_cart);
    if cart && kind == "group" {
        return Err(strings::GROUP_IN_CART);
    }
    let mut commands = Vec::new();
    let mut network = workspace.network_patches.first().map(|p| p.id);
    if kind == "network" && network.is_none() {
        let patch = NetworkPatch {
            id: NetworkPatchId(Uuid::new_v4()),
            name: strings::NEW_NETWORK_PATCH.to_owned(),
            host: "127.0.0.1".to_owned(),
            port: 53_000,
            protocol: NetworkProtocol::Udp,
            interface: None,
            message: Default::default(),
        };
        network = Some(patch.id);
        commands.push(Command::AddNetworkPatch { index: 0, patch });
    }
    let mut cue = new_cue(kind, workspace, network).ok_or(strings::NO_PATCH)?;
    let id = cue.id;
    cue.cart_position = if cart { tile } else { None };
    if let [only] = selected
        && let Some(target) = store.cue(*only)
        && target_problem(&cue, Target::Cue(target)).is_none()
    {
        cue.kind.set_target(Some(target.id));
    }
    let wrapped = if kind == "group" && at.is_none() {
        top_level(store, selected)
    } else {
        Vec::new()
    };
    let at = match (at, wrapped.first()) {
        _ if cart => end_of(store, list),
        (Some(at), _) => at,
        (None, Some(first)) if wrapped.len() >= 2 => {
            place(store, *first).unwrap_or_else(|| end_of(store, list))
        }
        _ => insertion(store, list, selected),
    };
    let into = at.list;
    commands.push(Command::AddCue {
        at,
        cue,
        auto_number: true,
    });
    if wrapped.len() >= 2 {
        for (index, child) in wrapped.into_iter().enumerate() {
            commands.push(Command::ReparentCue {
                id: child,
                to: Position {
                    list: into,
                    parent: Some(id),
                    index,
                },
            });
        }
    }
    all(commands)
        .map(|command| (command, id))
        .ok_or(strings::NO_PATCH)
}

pub enum FileKind {
    Audio,
    Video,
}

pub fn file_kind(path: &std::path::Path) -> Option<FileKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if AUDIO_FILES.contains(&ext.as_str()) {
        Some(FileKind::Audio)
    } else if VIDEO_FILES.contains(&ext.as_str()) {
        Some(FileKind::Video)
    } else {
        None
    }
}

/// The edit that adds a cue for each of some files.
pub struct AddedFiles {
    pub command: Command,
    /// The new cues, in the files' order.
    pub cues: Vec<CueId>,
    /// Files whose names cannot be sent.
    pub unreadable: usize,
    /// Files past what one message to the engine holds.
    pub over: usize,
}

/// The most an edit may take of a message to the engine, which ends a connection that sends it a
/// longer one; the rest is what the message says beside the edit.
const MAX_EDIT_BYTES: usize = MAX_CLIENT_FRAME_BYTES - 64 * 1024;

/// The edit that adds a cue for each file, in order. In a cart the first cue goes on `tile` when
/// one is given, the others on the first free tiles.
pub fn add_files(
    store: &Store,
    files: &[std::path::PathBuf],
    at: Position,
    tile: Option<CartPosition>,
) -> Result<AddedFiles, &'static str> {
    let mut commands = Vec::new();
    let mut cues = Vec::new();
    let mut unreadable = 0;
    let mut bytes = 0;
    for (n, file) in files.iter().enumerate() {
        let (Some(kind), Some(path)) = (file_kind(file), file.to_str()) else {
            unreadable += 1;
            continue;
        };
        let kind = match kind {
            FileKind::Audio => "audio",
            FileKind::Video => "video",
        };
        let mut cue = new_cue(kind, store.workspace(), None).ok_or(strings::NO_PATCH)?;
        // As the system writes it: the engine makes it the show file's form.
        match &mut cue.kind {
            CueKind::Audio { media, .. } | CueKind::Video { media, .. } => {
                *media = Some(MediaRef::new(path));
            }
            _ => {}
        }
        if commands.is_empty() {
            cue.cart_position = tile;
        }
        let id = cue.id;
        let command = Command::AddCue {
            at: Position {
                index: at.index + commands.len(),
                ..at.clone()
            },
            cue,
            auto_number: true,
        };
        // A template can hold long notes or many effects, which every cue made from it repeats.
        bytes += serde_json::to_vec(&command).map_or(0, |json| json.len() + 1);
        if bytes > MAX_EDIT_BYTES {
            let command = all(commands).ok_or(strings::NOT_MEDIA)?;
            let over = files.len() - n;
            return Ok(AddedFiles {
                command,
                cues,
                unreadable,
                over,
            });
        }
        cues.push(id);
        commands.push(command);
    }
    let command = all(commands).ok_or(strings::NOT_MEDIA)?;
    Ok(AddedFiles {
        command,
        cues,
        unreadable,
        over: 0,
    })
}

// Where cues are and go

/// Several edits as one undo step.
pub fn all(mut commands: Vec<Command>) -> Option<Command> {
    match commands.len() {
        0 => None,
        1 => commands.pop(),
        _ => Some(Command::Transaction { commands }),
    }
}

pub fn set(id: CueId, property: CueProperty) -> Command {
    Command::SetCueProperty { id, property }
}

/// The edit that makes a cue's own settings what `edit` makes of them, sending only the fields
/// that change. `None` when nothing does. Not for a Group, whose mode has a property of its own.
pub fn change(cue: &Cue, edit: impl FnOnce(&mut CueKind)) -> Option<Command> {
    let mut kind = cue.kind.clone();
    edit(&mut kind);
    let value = changed_fields(&cue.kind, &kind)?;
    Some(set(cue.id, CueProperty::KindFields { value }))
}

fn changed_fields(old: &CueKind, new: &CueKind) -> Option<serde_json::Map<String, Value>> {
    if old == new {
        return None;
    }
    let (Value::Object(old), Value::Object(new)) = (
        serde_json::to_value(old).ok()?,
        serde_json::to_value(new).ok()?,
    ) else {
        return None;
    };
    let kind_type = old.get("type").and_then(Value::as_str).unwrap_or_default();
    let mut fields = serde_json::Map::new();
    for (key, value) in &new {
        let before = old.get(key);
        if before == Some(value) {
            continue;
        }
        // Only the parts that change are sent, so two edits of different parts (a Fade's rate
        // box ticked, then its rate typed) both hold when the second is sent before the first
        // is answered. A field the kind leaves out at its default changes from that default.
        let unset = || openlab_core::omitted_kind_field(kind_type, key);
        let sent = match before
            .cloned()
            .or_else(unset)
            .filter(|_| openlab_core::PARTIAL_KIND_FIELDS.contains(&key.as_str()))
        {
            Some(before) => changed_parts(&before, value),
            None => value.clone(),
        };
        fields.insert(key.clone(), sent);
    }
    // A field left out of the new kind is at its default again, which has to be said; of a
    // partial one only the parts that change, or a part typed just before would be sent back.
    for (key, before) in old.iter().filter(|(k, _)| !new.contains_key(*k)) {
        let unset = openlab_core::omitted_kind_field(kind_type, key).unwrap_or(Value::Null);
        let value = if openlab_core::PARTIAL_KIND_FIELDS.contains(&key.as_str()) {
            changed_parts(before, &unset)
        } else {
            unset
        };
        fields.insert(key.clone(), value);
    }
    // New words sent without their styled parts would lose them.
    if fields.contains_key("text")
        && let Some(runs) = new.get("runs")
    {
        fields.insert("runs".to_owned(), runs.clone());
    }
    (!fields.is_empty()).then_some(fields)
}

fn changed_parts(old: &Value, new: &Value) -> Value {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => Value::Object(
            new.iter()
                .filter(|(key, value)| old.get(*key) != Some(value))
                .map(|(key, value)| {
                    let part = old
                        .get(key)
                        .map_or_else(|| value.clone(), |o| changed_parts(o, value));
                    (key.clone(), part)
                })
                .collect(),
        ),
        _ => new.clone(),
    }
}

/// One property on every cue, as one undo step.
pub fn set_all(ids: &[CueId], property: CueProperty) -> Option<Command> {
    match ids {
        [] => None,
        [id] => Some(set(*id, property)),
        _ => Some(Command::BatchSet {
            ids: ids.to_vec(),
            property,
        }),
    }
}

/// Where a cue stands.
pub fn place(store: &Store, id: CueId) -> Option<Position> {
    let index = store.index();
    let parent = match index.container(id)? {
        CueContainer::Group(group) => Some(group),
        CueContainer::List(_) => None,
    };
    Some(Position {
        list: index.list_of(id)?,
        parent,
        index: index.position(id)?,
    })
}

/// The cue on a cart's tile, if one is there.
pub fn cart_cue(store: &Store, list: CueListId, tile: CartPosition) -> Option<&Cue> {
    store
        .list(list)?
        .cues
        .iter()
        .find(|c| c.cart_position == Some(tile))
}

pub fn end_of(store: &Store, list: CueListId) -> Position {
    Position {
        list,
        parent: None,
        index: store.list(list).map_or(0, |l| l.cues.len()),
    }
}

/// Where a new cue goes: after the last selected cue, beside it; into a selected group, last; at
/// the end of the list with nothing selected.
pub fn insertion(store: &Store, list: CueListId, selected: &[CueId]) -> Position {
    let last = selected.last().and_then(|id| store.cue(*id));
    match last {
        Some(cue) if matches!(cue.kind, CueKind::Group { .. }) => Position {
            list,
            parent: Some(cue.id),
            index: cue.children().len(),
        },
        Some(cue) => place(store, cue.id).map_or_else(
            || end_of(store, list),
            |p| Position {
                index: p.index + 1,
                ..p
            },
        ),
        None => end_of(store, list),
    }
}

/// The cues of `ids` still there whose groups are not among them, in the order given.
pub fn top_level(store: &Store, ids: &[CueId]) -> Vec<CueId> {
    let chosen: HashSet<CueId> = ids.iter().copied().collect();
    ids.iter()
        .copied()
        .filter(|id| {
            store.cue(*id).is_some() && !store.index().ancestors(*id).any(|a| chosen.contains(&a))
        })
        .collect()
}

/// Whether `ids` can go into `parent`: not into themselves or what is in them.
pub fn can_move(store: &Store, ids: &[CueId], parent: Option<CueId>) -> bool {
    let Some(parent) = parent else {
        return !ids.is_empty();
    };
    !ids.is_empty()
        && !ids.contains(&parent)
        && !store.index().ancestors(parent).any(|a| ids.contains(&a))
}

/// The edit that puts `ids` (in list order) before child `to.index`, keeping their order.
pub fn moves(store: &Store, ids: &[CueId], to: Position) -> Option<Command> {
    let ids = top_level(store, ids);
    if !can_move(store, &ids, to.parent) {
        return None;
    }
    let container = to
        .parent
        .map_or(CueContainer::List(to.list), CueContainer::Group);
    let kids = store.index().kids(container);
    let moving: HashSet<CueId> = ids.iter().copied().collect();
    let anchor = kids
        .iter()
        .skip(to.index)
        .copied()
        .find(|k| !moving.contains(k));
    let mut order: Vec<CueId> = kids.to_vec();
    let mut commands = Vec::new();
    for id in ids {
        let from = order.iter().position(|k| *k == id);
        order.retain(|k| *k != id);
        let index = anchor
            .and_then(|a| order.iter().position(|k| *k == a))
            .unwrap_or(order.len());
        order.insert(index, id);
        match from {
            // Already there: a command would only leave an undo step that does nothing.
            Some(from) if from == index => {}
            Some(_) => commands.push(Command::MoveCue { id, index }),
            None => commands.push(Command::ReparentCue {
                id,
                to: Position {
                    index,
                    ..to.clone()
                },
            }),
        }
    }
    all(commands)
}

/// The edit that moves the selected cues one place up or down among their siblings; one at the
/// end stays, and so does one behind it that is selected too.
pub fn nudge(store: &Store, ids: &[CueId], down: bool) -> Option<Command> {
    let ids = top_level(store, ids);
    let chosen: HashSet<CueId> = ids.iter().copied().collect();
    let mut moved: HashSet<CueId> = HashSet::new();
    let mut commands = Vec::new();
    let ordered: Vec<CueId> = if down {
        ids.into_iter().rev().collect()
    } else {
        ids
    };
    for id in ordered {
        let Some(at) = place(store, id) else { continue };
        let container = at
            .parent
            .map_or(CueContainer::List(at.list), CueContainer::Group);
        let to = if down {
            Some(at.index + 1)
        } else {
            at.index.checked_sub(1)
        };
        let neighbour = to.and_then(|to| store.index().kids(container).get(to).copied());
        let (Some(index), Some(neighbour)) = (to, neighbour) else {
            continue;
        };
        if chosen.contains(&neighbour) && !moved.contains(&neighbour) {
            continue;
        }
        moved.insert(id);
        commands.push(Command::MoveCue { id, index });
    }
    all(commands)
}

/// `id` when it is a Playlist group, and how many cues it has.
pub fn playlist(store: &Store, id: CueId) -> Option<(CueId, usize)> {
    match &store.cue(id)?.kind {
        CueKind::Group {
            mode: GroupMode::Playlist { .. },
            ..
        } => Some((id, store.index().kids(CueContainer::Group(id)).len())),
        _ => None,
    }
}

/// The edit that puts the cues of a group in a new random order, never the one they have. Only
/// their places change: one that plays goes on.
pub fn shuffle(store: &Store, group: CueId) -> Option<Command> {
    let mut now = store.index().kids(CueContainer::Group(group)).to_vec();
    let mut order: Vec<(uuid::Uuid, CueId)> =
        now.iter().map(|id| (uuid::Uuid::new_v4(), *id)).collect();
    order.sort_unstable();
    let mut order: Vec<CueId> = order.into_iter().map(|(_, id)| id).collect();
    if order == now {
        let step = order.len().min(1);
        order.rotate_left(step);
    }
    let mut commands = Vec::new();
    for (index, id) in order.into_iter().enumerate() {
        if now.get(index) == Some(&id) {
            continue;
        }
        commands.push(Command::MoveCue { id, index });
        now.retain(|c| *c != id);
        now.insert(index.min(now.len()), id);
    }
    all(commands)
}

/// The edit that deletes `ids`, and the cue the selection goes to: the next one, else the one
/// before, else their group.
pub fn delete(store: &Store, ids: &[CueId]) -> Option<(Command, Option<CueId>)> {
    let ids = top_level(store, ids);
    let first = *ids.first()?;
    let at = place(store, first)?;
    let container = at
        .parent
        .map_or(CueContainer::List(at.list), CueContainer::Group);
    let kids = store.index().kids(container);
    let last = kids
        .iter()
        .rposition(|k| ids.contains(k))
        .unwrap_or(at.index);
    let next = kids
        .iter()
        .skip(last + 1)
        .find(|k| !ids.contains(k))
        .or_else(|| kids.iter().take(at.index).rev().find(|k| !ids.contains(k)))
        .copied()
        .or(at.parent);
    let command = all(ids
        .iter()
        .map(|id| Command::RemoveCue { id: *id })
        .collect())?;
    Some((command, next))
}

/// The edit that takes the numbers off `ids`.
pub fn clear_numbers(store: &Store, ids: &[CueId]) -> Option<Command> {
    let numbers: Vec<NumberAssignment> = ids
        .iter()
        .filter(|id| store.cue(**id).is_some_and(|c| c.number.is_some()))
        .map(|id| NumberAssignment {
            id: *id,
            number: None,
        })
        .collect();
    (!numbers.is_empty()).then_some(Command::SetCueNumbers { numbers })
}

// The clipboard

const CLIPBOARD_VERSION: u64 = 1;
/// A clipboard over this is not read: far over any show's cues.
const MAX_CLIPBOARD: usize = 64 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
struct Clipboard {
    openlab_cues: u64,
    cues: Vec<Cue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_dir: Option<String>,
    /// Copied from this show on another computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_show: Option<openlab_core::WorkspaceId>,
}

/// The folder of the show's file, which its relative media paths mean.
fn show_folder(store: &Store) -> Option<String> {
    store
        .document
        .path
        .as_deref()
        .and_then(|p| std::path::Path::new(p).parent())
        .and_then(|p| p.to_str())
        .map(str::to_owned)
        // Another computer's folder is no folder here.
        .filter(|_| store.host.is_none())
}

/// The cues as clipboard text. Their relative media paths mean the folder of the show they are
/// from.
pub fn copy(store: &Store, ids: &[CueId]) -> Option<String> {
    let cues: Vec<Cue> = top_level(store, ids)
        .into_iter()
        .filter_map(|id| store.cue(id).cloned())
        .collect();
    if cues.is_empty() {
        return None;
    }
    serde_json::to_string(&Clipboard {
        openlab_cues: CLIPBOARD_VERSION,
        cues,
        source_dir: show_folder(store),
        remote_show: store.host.as_ref().map(|_| store.workspace().id),
    })
    .ok()
}

/// Whether clipboard text is cues with files copied from a show on another computer, for a
/// `store` that is not that show: the same path may be another file here, or none.
pub fn is_foreign_files(store: &Store, text: &str) -> bool {
    if text.len() > MAX_CLIPBOARD {
        return false;
    }
    let Ok(clipboard) = serde_json::from_str::<Clipboard>(text) else {
        return false;
    };
    let foreign = clipboard
        .remote_show
        .is_some_and(|show| show != store.workspace().id);
    let mut left: Vec<&Cue> = clipboard.cues.iter().collect();
    while let Some(cue) = left.pop() {
        if foreign && cue.kind.media().is_some_and(|m| !m.as_str().is_empty()) {
            return true;
        }
        left.extend(cue.children());
    }
    false
}

/// The edit that pastes clipboard text, where a new cue would go; `None` when it is not cues.
/// A cart takes them at its end: the first on `tile` when an empty tile was chosen (else its own
/// tile if free), the others on the first free tiles, as the engine places them.
pub fn paste(
    store: &Store,
    list: CueListId,
    selected: &[CueId],
    text: &str,
    tile: Option<CartPosition>,
) -> Option<(Command, Position, usize)> {
    if text.len() > MAX_CLIPBOARD {
        return None;
    }
    let mut clipboard: Clipboard = serde_json::from_str(text).ok()?;
    let count = clipboard.cues.len();
    if clipboard.openlab_cues != CLIPBOARD_VERSION || count == 0 {
        return None;
    }
    let at = if store.list(list).is_some_and(CueList::is_cart) {
        if let Some(tile) = tile {
            for (n, cue) in clipboard.cues.iter_mut().enumerate() {
                cue.cart_position = (n == 0).then_some(tile);
            }
        }
        end_of(store, list)
    } else {
        insertion(store, list, selected)
    };
    let command = Command::PasteClipboard {
        at: at.clone(),
        cues: clipboard.cues,
        source_dir: clipboard.source_dir,
    };
    Some((command, at, count))
}

/// Whether any of `ids` is a cue of `list` still.
pub fn any_of(store: &Store, list: CueListId, ids: &[CueId]) -> bool {
    ids.iter()
        .any(|id| store.index().list_of(*id) == Some(list))
}

/// The edit that puts copies of the cues of `ids` that are in `at`'s list still there, in list
/// order, and how many it puts there: a paste of the cues as they are now. `None` with none left,
/// or when the group they were dropped in is gone.
pub fn copies(store: &Store, ids: &[CueId], at: Position) -> Option<(Command, Position, usize)> {
    let index = store.index();
    if at
        .parent
        .is_some_and(|group| index.list_of(group) != Some(at.list))
    {
        return None;
    }
    let dragged: HashSet<CueId> = ids.iter().copied().collect();
    let mut ordered = index.list_order(at.list);
    ordered.retain(|id| dragged.contains(id));
    let cues: Vec<Cue> = top_level(store, &ordered)
        .into_iter()
        .filter_map(|id| store.cue(id).cloned())
        .collect();
    let count = cues.len();
    if count == 0 {
        return None;
    }
    let command = Command::PasteClipboard {
        at: at.clone(),
        cues,
        source_dir: show_folder(store),
    };
    Some((command, at, count))
}

/// Whether an edit is longer than a message to the engine may be: sent, it would cost the
/// connection.
pub fn is_too_long(command: &Command) -> bool {
    serde_json::to_vec(command).is_ok_and(|json| json.len() > MAX_EDIT_BYTES)
}

/// The cues clipboard text holds, in the order copied; `None` when it is not cues.
pub fn clipboard_cues(text: &str) -> Option<Vec<Cue>> {
    if text.len() > MAX_CLIPBOARD {
        return None;
    }
    let clipboard: Clipboard = serde_json::from_str(text).ok()?;
    (clipboard.openlab_cues == CLIPBOARD_VERSION && !clipboard.cues.is_empty())
        .then_some(clipboard.cues)
}

/// Whether a cue makes sound: an Audio or Mic cue, or a Video cue whose movie has some.
pub fn sounds(store: &Store, cue: &Cue) -> bool {
    match cue.kind {
        CueKind::Audio { .. } | CueKind::Mic { .. } => true,
        CueKind::Video { .. } => store
            .durations
            .get(&cue.id)
            .is_some_and(|d| !d.audio_tracks.is_empty()),
        _ => false,
    }
}

/// Whether text is cues another list copied.
pub fn is_clipboard(text: &str) -> bool {
    text.len() <= MAX_CLIPBOARD && text.starts_with("{\"openlab_cues\":")
}

/// Steps each selected Fade or Reset cue between its cue and a patch as its target, as one undo
/// step; others are left alone. `None`: no such cue, or no patch to aim at.
pub fn cycle_target_type(store: &Store, ids: &[CueId]) -> Option<Command> {
    let first_patch = store.workspace().patches.first().map(|p| p.id);
    let edits = ids.iter().filter_map(|id| {
        let cue = store.cue(*id)?;
        let kept = match &cue.kind {
            CueKind::Fade { target_patch, .. } | CueKind::Reset { target_patch, .. } => {
                *target_patch
            }
            _ => return None,
        };
        let value = if cue.kind.target_type().is_cue() {
            serde_json::json!({ "target_type": "patch", "target_patch": kept.or(first_patch)? })
        } else {
            serde_json::json!({ "target_type": "cue" })
        };
        let serde_json::Value::Object(value) = value else {
            return None;
        };
        Some(set(*id, CueProperty::KindFields { value }))
    });
    all(edits.collect())
}

// Typed values

/// Why `target` cannot be the target of `cue`.
pub fn target_problem(cue: &Cue, target: Target<'_>) -> Option<&'static str> {
    let target = match target {
        Target::Cue(target) => target,
        Target::List(_) => {
            let kind = &cue.kind;
            let never = matches!(kind, CueKind::Devamp { .. } | CueKind::Target { .. });
            return if !kind.has_target() {
                Some(strings::NO_TARGET_KIND)
            } else {
                never.then_some(strings::WRONG_TARGET)
            };
        }
    };
    let kind = &target.kind;
    let sound_or_picture = matches!(
        kind,
        CueKind::Audio { .. } | CueKind::Mic { .. } | CueKind::Video { .. } | CueKind::Text { .. }
    );
    let ok = match cue.kind {
        _ if !cue.kind.has_target() => return Some(strings::NO_TARGET_KIND),
        _ if cue.id == target.id => return Some(strings::SELF_TARGET),
        CueKind::Target { .. } => kind.has_target() && !matches!(kind, CueKind::Fade { .. }),
        CueKind::Fade { .. } => sound_or_picture || matches!(kind, CueKind::Group { .. }),
        CueKind::Devamp { .. } => matches!(
            kind,
            CueKind::Audio { .. }
                | CueKind::Video { .. }
                | CueKind::Group {
                    mode: GroupMode::Playlist { .. },
                    ..
                }
        ),
        _ => true,
    };
    (!ok).then_some(strings::WRONG_TARGET)
}

/// A field of a cue that text is typed into, in the list and in the inspector alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Number,
    Name,
    Target,
    PreWait,
    Duration,
    PostWait,
}

impl Field {
    /// What the field holds before anything is typed.
    pub fn text(self, store: &Store, cue: &Cue) -> String {
        match self {
            Self::Number => cue.number.clone().unwrap_or_default(),
            Self::Name => cue.display_name().into_owned(),
            Self::Target => cue
                .kind
                .cue_target()
                .and_then(|id| store.target(id))
                .and_then(|target| target_number(store, target))
                .unwrap_or_default()
                .to_owned(),
            Self::PreWait => times::precise(cue.pre_wait),
            Self::PostWait => times::precise(post_wait(store, cue)),
            Self::Duration => duration(store.workspace(), cue, store.durations.get(&cue.id))
                .map(times::precise)
                .unwrap_or_default(),
        }
    }

    /// Whether the field takes typing for this cue.
    pub fn is_typed(self, store: &Store, cue: &Cue) -> bool {
        match self {
            Self::Target => cue.kind.has_target() && cue.kind.target_type().is_cue(),
            Self::Duration => {
                duration_is_typed(store.workspace(), cue, store.durations.get(&cue.id))
            }
            // An auto-follow cue goes on when it ends. A Wait cue's is its length: typing one sets both.
            Self::PostWait => cue.continue_mode != ContinueMode::AutoFollow,
            _ => true,
        }
    }

    /// Whether the inspector's one field for several cues takes typing: a number is one cue's own,
    /// and one post-wait that counts is enough, as in the macOS app.
    pub fn is_typed_for(self, store: &Store, cues: &[&Cue]) -> bool {
        match self {
            Self::Number => cues.len() == 1,
            Self::PostWait => cues.iter().any(|c| self.is_typed(store, c)),
            _ => cues.iter().all(|c| self.is_typed(store, c)),
        }
    }

    /// The edit that typed `text` makes: none when it changes nothing, or why it cannot be.
    pub fn command(
        self,
        store: &Store,
        cue: &Cue,
        text: &str,
    ) -> Result<Option<Command>, &'static str> {
        let trimmed = text.trim();
        // A Target emptied clears what the cue has, also when it reads empty by now (its number
        // has come to mean something else): a field left as it opened is not asked about.
        let clears = self == Self::Target && trimmed.is_empty() && cue.kind.cue_target().is_some();
        if text == self.text(store, cue) && !clears {
            return Ok(None);
        }
        let seconds = || match times::parse(text) {
            Some(seconds) => Ok(seconds),
            None if times::parse(&text.replace(',', ".")).is_some() => Err(strings::DECIMAL_COMMA),
            None => Err(strings::BAD_TIME),
        };
        let property = match self {
            Self::Number => {
                let number = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                if number == cue.number {
                    return Ok(None);
                }
                if by_number(store.workspace(), trimmed).is_some_and(|other| other.id != cue.id) {
                    return Err(strings::NUMBER_TAKEN);
                }
                return Ok(Some(Command::SetCueNumbers {
                    numbers: vec![NumberAssignment { id: cue.id, number }],
                }));
            }
            Self::Name if text.is_empty() && cue.name.is_empty() => return Ok(None),
            Self::Name => CueProperty::Name {
                value: text.to_owned(),
            },
            Self::Target if trimmed.is_empty() => CueProperty::Target { value: None },
            Self::Target => {
                let target =
                    target_by_number(store.workspace(), trimmed).ok_or(strings::UNKNOWN_TARGET)?;
                if let Some(problem) = target_problem(cue, target) {
                    return Err(problem);
                }
                CueProperty::Target {
                    value: Some(target.id()),
                }
            }
            Self::PreWait => CueProperty::PreWait { value: seconds()? },
            Self::PostWait => CueProperty::PostWait { value: seconds()? },
            Self::Duration if !self.is_typed(store, cue) => return Err(strings::FIXED_DURATION),
            Self::Duration if matches!(cue.kind, CueKind::Video { .. }) => {
                // A picture with no length stays up until it is stopped.
                let value = if trimmed.is_empty() { 0.0 } else { seconds()? };
                let value = if value > 0.0 {
                    serde_json::json!(value)
                } else {
                    serde_json::Value::Null
                };
                CueProperty::KindFields {
                    value: serde_json::Map::from_iter([("duration".to_owned(), value)]),
                }
            }
            // A Mic cue with none plays until it is stopped.
            Self::Duration if matches!(cue.kind, CueKind::Mic { .. }) && trimmed.is_empty() => {
                CueProperty::Duration { value: 0.0 }
            }
            Self::Duration => CueProperty::Duration { value: seconds()? },
        };
        Ok(Some(set(cue.id, property)))
    }
}

/// What the Post-Wait column reads while nothing runs.
pub fn post_wait(store: &Store, cue: &Cue) -> f64 {
    if cue.continue_mode == ContinueMode::AutoFollow
        && let Some(length) = duration(store.workspace(), cue, store.durations.get(&cue.id))
    {
        return length;
    }
    cue.effective_post_wait()
}
