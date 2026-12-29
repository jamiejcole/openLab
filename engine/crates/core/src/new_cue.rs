// SPDX-License-Identifier: GPL-3.0-or-later

//! What a new cue holds, whoever makes it: the app or a remote.

use crate::{
    ContinueMode, Crosspoint, Cue, CueId, CueKind, CueLevels, CueOutput, DevampMode, DuckOthers,
    FadeAndStopOthers, FadeCurve, FadeLevels, FadeMode, FadeSpec, GroupMode, MAX_CHANNELS,
    NetworkPatch, NetworkPatchId, NetworkProtocol, PatchId, PlayCount, SecondTrigger, StageId,
    TargetType, TimecodeRate, Triggers, VideoSound, Workspace,
};

/// The time a new Timecode cue starts and ends at: one and two hours, in frames of its rate.
const NEW_TIMECODE: (u32, u32) = (108_000, 216_000);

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

/// What a new cue of a type (one of [`crate::CUE_TYPES`]) holds. `None`: the workspace has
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
            crossfade: Box::default(),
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

/// The new cue `id` of a type, one of [`crate::CUE_TYPES`]: from the workspace's template for its type if
/// it has one, what of it is gone from the workspace replaced. `network`: where a new Network cue sends if
/// its template says nowhere there is. `None`: no such type, or the workspace has no patch for it.
pub fn new_cue(
    id: CueId,
    kind: &str,
    workspace: &Workspace,
    network: Option<NetworkPatchId>,
) -> Option<Cue> {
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
        color: crate::CueColor::None,
        second_color: crate::CueColor::None,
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

/// The name of a new cue list, the `count`th of the workspace.
pub fn new_list_name(count: usize) -> String {
    format!("Cue List {count}")
}

/// The name of a new cart, the `count`th of the workspace: the first is plain.
pub fn new_cart_name(count: usize) -> String {
    if count <= 1 {
        "Cue Cart".to_owned()
    } else {
        format!("Cue Cart {count}")
    }
}

/// The network patch a workspace without one gets with its first new Network cue: OSC to a program on this
/// computer.
pub fn first_network_patch(id: NetworkPatchId) -> NetworkPatch {
    NetworkPatch {
        id,
        name: "Network 1".to_owned(),
        host: "127.0.0.1".to_owned(),
        port: 53_000,
        protocol: NetworkProtocol::Udp,
        interface: None,
        message: Default::default(),
    }
}
