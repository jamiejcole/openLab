// SPDX-License-Identifier: GPL-3.0-or-later

//! QLab 5 workspace to openLab workspace. Field names are QLab's as stored; levels in the file
//! are linear gains (1.0 is 0 dB) and become dB here.

use std::collections::{HashMap, VecDeque};

use uuid::Uuid;

use super::archive::{Archive, Fields};
use super::plist::{Budget, MAX_KEPT, MAX_WORK, Share, Value};
use super::{
    MAX_QLAB_CUES, MAX_QLAB_LISTS, MAX_QLAB_PATCHES, Placeholder, QLAB_MAJOR, QlabAudioPatch,
    QlabError, QlabFile, QlabImport, QlabNote, QlabNoteKind, QlabNoteSeverity, QlabPlaceholder,
    QlabReport, QlabStage, QlabUnsupported, QlabUnsupportedReason, QlabVideoOutput,
};
use crate::cart::{CartGrid, CartPosition, DEFAULT_CART_SIZE, MAX_CART_SIZE, MIN_CART_SIZE};
use crate::collab::is_invisible;
use crate::cue::{
    ContinueMode, CrossfadeSide, Crosspoint, Cue, CueColor, CueKind, CueLevels, CueOutput,
    DevampMode, DuckOthers, FadeAndStopOthers, FadeCrosspoint, FadeCurve, FadeLevels, FadeMode,
    FadeSpec, GroupMode, Hotkey, MAX_CHANNELS, MAX_CUE_OUTPUTS, MAX_DB, MAX_DEVICE_OUTPUTS,
    MAX_SLICE_MARKERS, MAX_TIME, MediaRef, Modifiers, OscArg, OthersScope, PatchFadeLevels,
    PlayCount, PlaylistCrossfade, SILENCE_DB, SecondTrigger, SliceMarker, TargetType, Triggers,
    WallClockTrigger, Weekday, Weekdays,
};
use crate::fade_curve::{
    AudioDomain, CurvePoint, CurveShape, CurveType, DEFAULT_CURVE_PARAMETER, FadeCueCurve,
    MAX_CURVE_POINTS,
};
use crate::list_settings::ListSettings;
use crate::mic::{InputDevice, InputPatch, MAX_INPUT_CHANNEL, MAX_MIC_CHANNELS};
use crate::model::{
    CueId, CueList, CueListId, DeviceOutputLevel, InputPatchId, NetworkPatch, NetworkPatchId,
    NetworkProtocol, OutputPatch, PatchCrosspoint, PatchId, PatchOutput, RegionId, RouteId,
    StageId, TransportHotkeys, Workspace, WorkspaceId,
};
use crate::network_send::{NetworkFadeType, NetworkNumberType, NetworkSend};
use crate::osc_access::OscAccess;
use crate::playback_rate::FadeRate;
use crate::stage_link::MAX_PATH_BYTES;
use crate::validate::{
    MAX_CUE_NAME_BYTES, MAX_CUE_NOTES_BYTES, MAX_GROUP_DEPTH, MAX_NAME_SCALARS, MAX_NETWORK_ARGS,
    MAX_NETWORK_STRING_BYTES,
};
use crate::video::{
    MAX_ROUTES, MAX_STAGES, OutputRoute, Region, RouteScaling, Stage, fill_guide_colours,
};
use crate::video_geometry::{
    Crop, FadeGeometry, FillStyle, Orientation, Pair, RotationType, VideoGeometry,
};
use crate::video_sound::VideoSound;
use crate::video_timing::VideoTiming;
use crate::{MAX_CUE_LAYER, OUTPUT_MAX_DB_RANGE, OUTPUT_MIN_DB_RANGE};

/// Rows of a level matrix that are inputs (file channels): QLab's 24, within openLab's
/// limit on file channels.
const MAX_INPUT_ROWS: u32 = 24;

pub(super) fn convert(
    bytes: &[u8],
    ids: &mut dyn FnMut() -> Uuid,
    media: &mut dyn FnMut(&QlabFile) -> Option<MediaRef>,
) -> Result<QlabImport, QlabError> {
    let budget = Budget::new(MAX_WORK, MAX_KEPT);
    let mut opened = 0;
    let top = Archive::open(bytes, &budget, &mut opened)?;
    let root: HashMap<String, Value<'_>> = top.dict(Some(top.root()?))?.into_iter().collect();
    check_version(&top, &root)?;
    let lists_data = top
        .data(root.get("cueLists").copied())?
        .ok_or(QlabError::NotQlab)?;
    let lists = Archive::open(lists_data, &budget, &mut opened)?;
    let name = top
        .string(root.get("workspaceName").copied())?
        .unwrap_or_default();
    let name = cut_name(name.strip_suffix(".qlab5").unwrap_or(&name));
    let mut c = Converter {
        ar: &lists,
        ids,
        media,
        report: QlabReport {
            workspace_name: name.clone(),
            qlab_version: cut_name(
                &top.string(root.get("QLabShortVersionString").copied())?
                    .unwrap_or_default(),
            ),
            ..QlabReport::default()
        },
        placeholders: Vec::new(),
        cue_ids: HashMap::new(),
        cue_order: Vec::new(),
        numbers: HashMap::new(),
        numbers_added: Vec::new(),
        pending: Vec::new(),
        list_ids: HashMap::new(),
        list_numbers: HashMap::new(),
        patches: Vec::new(),
        net_patches: Vec::new(),
        input_patches: Vec::new(),
        stages: Vec::new(),
        simple_stage: None,
        count: 0,
    };
    let mut ws = Workspace::new_empty(
        WorkspaceId(c.id()),
        CueListId(c.id()),
        PatchId(c.id()),
        NetworkPatchId(c.id()),
    );
    ws.name = name;
    let seed = c.id().as_u128() as u32;
    ws.settings.osc_access = OscAccess::new_workspace(seed);
    c.note_setting(
        "OSC access passcodes were not kept; the new workspace has a passcode of its own.",
    );
    let settings: HashMap<String, Value<'_>> = top
        .dict(root.get("settings").copied())?
        .into_iter()
        .collect();
    c.settings(&top, &settings, &mut ws)?;
    c.patches(&top, &settings, &mut ws)?;
    c.input_patches(&top, &settings, &mut ws)?;
    c.network_patches(&top, &settings, &mut ws)?;
    c.video(&top, &settings, &mut ws)?;
    c.cue_lists(&mut ws)?;
    c.resolve_targets(&mut ws);
    let Converter {
        report,
        placeholders,
        cue_order,
        patches,
        ..
    } = c;
    let routes = ws_routes(&report, &ws);
    Ok(QlabImport {
        workspace: ws,
        report,
        placeholders,
        patches: patches.into_iter().map(|(q, id, _)| (q, id)).collect(),
        routes,
        cues: cue_order,
    })
}

/// The new route of each QLab route, in order (routes are made in the report's order).
fn ws_routes(report: &QlabReport, ws: &Workspace) -> Vec<(String, RouteId)> {
    report
        .video_outputs
        .iter()
        .zip(&ws.routes)
        .map(|(q, r)| (q.qlab_id.clone(), r.id))
        .collect()
}

/// Refuses a file that is not a QLab 5 workspace.
fn check_version(top: &Archive<'_>, root: &HashMap<String, Value<'_>>) -> Result<(), QlabError> {
    let version = top.string(root.get("QLabShortVersionString").copied())?;
    let Some(version) = version else {
        // A file with cue lists but no version is from before QLab 5 wrote one.
        return Err(if root.contains_key("cueLists") {
            QlabError::TooOld("4 or earlier".into())
        } else {
            QlabError::NotQlab
        });
    };
    if major(&version) < QLAB_MAJOR {
        return Err(QlabError::TooOld(version));
    }
    let needs = match root.get("QLabRequireMinimumVersion") {
        Some(v) => top.fields(*v)?.map(|f| top.string(f.get("versionString"))),
        None => None,
    }
    .transpose()?
    .flatten();
    if let Some(needs) = &needs
        && major(needs) > QLAB_MAJOR
    {
        return Err(QlabError::TooNew(needs.clone()));
    }
    if major(&version) > QLAB_MAJOR && needs.is_none() {
        return Err(QlabError::TooNew(version));
    }
    Ok(())
}

fn major(version: &str) -> u32 {
    version
        .split('.')
        .next()
        .and_then(|m| m.trim().parse().ok())
        .unwrap_or(0)
}

/// A target to resolve once every cue is converted.
enum Pending {
    Target { cue: CueId, qlab: String },
    NewTarget { cue: CueId, number: String },
}

struct Converter<'a, 'b> {
    ar: &'b Archive<'a>,
    ids: &'b mut dyn FnMut() -> Uuid,
    media: &'b mut dyn FnMut(&QlabFile) -> Option<MediaRef>,
    report: QlabReport,
    placeholders: Vec<QlabPlaceholder>,
    cue_ids: HashMap<String, CueId>,
    cue_order: Vec<(String, CueId)>,
    numbers: HashMap<String, CueId>,
    /// The keys of `numbers` in the order they were added, so a damaged cue's can be removed.
    numbers_added: Vec<String>,
    pending: Vec<Pending>,
    /// The file's cue lists and carts by QLab id and by number: a target may be one.
    list_ids: HashMap<String, CueListId>,
    list_numbers: HashMap<String, CueListId>,
    /// QLab id, new id, cue outputs.
    patches: Vec<(String, PatchId, u32)>,
    net_patches: Vec<(String, NetworkPatchId, bool)>,
    /// QLab id, new id of each audio input patch.
    input_patches: Vec<(String, InputPatchId)>,
    stages: Vec<(String, StageId)>,
    /// The stage made for QLab's single built-in stage, when it saved no stages.
    simple_stage: Option<StageId>,
    count: usize,
}

/// The fields every QLab cue has.
struct Common {
    qlab_id: String,
    number: String,
    name: String,
    notes: String,
    pre_wait: f64,
    post_wait: f64,
    continue_mode: ContinueMode,
}

/// What was read of a cue before its data turned out damaged.
#[derive(Default)]
struct Head {
    counted: bool,
    common: Option<Common>,
    id: Option<CueId>,
    class: String,
}

/// The lengths of the per-cue records at the start of a cue ([`Converter::roll_back`]).
struct Mark {
    order: usize,
    numbers: usize,
    pending: usize,
    placeholders: usize,
    unsupported: usize,
    notes: usize,
    omitted: u32,
}

/// Longest QLab unique id or class name kept, in bytes (QLab's ids are 36-character UUIDs).
const MAX_ID_BYTES: usize = 256;

/// Why a cue becomes a placeholder.
enum Kind {
    Converted(Box<CueKind>),
    Unsupported(QlabUnsupportedReason),
}

impl Converter<'_, '_> {
    fn id(&mut self) -> Uuid {
        (self.ids)()
    }

    fn note(&mut self, common: Option<&Common>, kind: QlabNoteKind, detail: impl Into<String>) {
        self.note_as(common, kind, kind.severity(), detail);
    }

    fn note_as(
        &mut self,
        common: Option<&Common>,
        kind: QlabNoteKind,
        severity: QlabNoteSeverity,
        detail: impl Into<String>,
    ) {
        if self.report.notes.len() >= super::MAX_QLAB_NOTES {
            self.report.notes_omitted = self.report.notes_omitted.saturating_add(1);
            return;
        }
        self.report.notes.push(QlabNote {
            qlab_id: common.map(|c| c.qlab_id.clone()),
            number: common.map(|c| c.number.clone()).unwrap_or_default(),
            name: common.map(|c| c.name.clone()).unwrap_or_default(),
            kind,
            severity,
            detail: detail.into(),
        });
    }

    fn note_setting(&mut self, detail: &str) {
        self.note(None, QlabNoteKind::Setting, detail);
    }

    // ---- Workspace settings ---------------------------------------------------------------

    fn settings(
        &mut self,
        top: &Archive<'_>,
        settings: &HashMap<String, Value<'_>>,
        ws: &mut Workspace,
    ) -> Result<(), QlabError> {
        let general: HashMap<String, Value<'_>> = top
            .dict(settings.get("General").copied())?
            .into_iter()
            .collect();
        let num =
            |key: &str| -> Result<Option<f64>, QlabError> { top.number(general.get(key).copied()) };
        let flag = |key: &str| -> Result<Option<bool>, QlabError> {
            top.boolean(general.get(key).copied())
        };
        let s = &mut ws.settings;
        if let Some(v) = num("panicDuration")? {
            s.panic_duration = v.clamp(0.0, crate::MAX_PANIC_DURATION);
        }
        if let Some(v) = num("minTimeBetweenGOs")? {
            s.min_go_interval = v.clamp(0.0, 10.0);
        }
        if let Some(v) = num("autoNumberIncrement")?.filter(|v| *v > 0.0) {
            s.auto_number_increment = v.min(crate::validate::MAX_AUTO_NUMBER);
        }
        if let Some(v) = flag("autoNumber")? {
            s.auto_number_new_cues = v;
        }
        if let Some(v) = flag("goRequiresKeyUp")? {
            s.go_needs_key_up = v;
        }
        if let Some(v) = flag("playbackPositionLockedToSelection")? {
            s.lock_playhead = v;
        }
        if let Some(v) = flag("autoLoad")? {
            s.new_cues_auto_load = v;
        }
        if let Some(v) = flag("doAutoCopy")? {
            s.copy_media_on_add = v;
        }
        let audio: HashMap<String, Value<'_>> = top
            .dict(settings.get("Audio").copied())?
            .into_iter()
            .collect();
        if let Some(v) = top.number(audio.get("maxVolume").copied())? {
            s.output_max_db = v.clamp(OUTPUT_MAX_DB_RANGE.0, OUTPUT_MAX_DB_RANGE.1);
        }
        if let Some(v) = top.number(audio.get("minVolume").copied())? {
            s.output_min_db = v.clamp(OUTPUT_MIN_DB_RANGE.0, OUTPUT_MIN_DB_RANGE.1);
        }
        self.key_map(top, settings.get("Key Map").copied(), ws)
    }

    /// The transport and editing keys. A key QLab's map leaves unset has none here.
    fn key_map(
        &mut self,
        top: &Archive<'_>,
        map: Option<Value<'_>>,
        ws: &mut Workspace,
    ) -> Result<(), QlabError> {
        let entries = top.dict(map)?;
        if entries.is_empty() {
            return Ok(());
        }
        let mut keys = TransportHotkeys {
            go: None,
            pause_all: None,
            resume_all: None,
            load_selected: None,
            pause_resume_selected: None,
            preview_selected: None,
            panic_selected: None,
            edit_number: None,
            edit_name: None,
            edit_notes: None,
            edit_target: None,
            edit_pre_wait: None,
            edit_duration: None,
            edit_post_wait: None,
            cycle_continue: None,
            toggle_flag: None,
            cycle_target_type: None,
            audition_go: None,
            audition_preview: None,
        };
        for (name, value) in entries {
            let slot = match name.as_str() {
                "go" => &mut keys.go,
                "pauseAll" => &mut keys.pause_all,
                "resumeAll" => &mut keys.resume_all,
                "loadSelected" => &mut keys.load_selected,
                "pauseResumeSelected" => &mut keys.pause_resume_selected,
                "preview" => &mut keys.preview_selected,
                "panicSelected" => &mut keys.panic_selected,
                "editNumber" => &mut keys.edit_number,
                "editName" => &mut keys.edit_name,
                "editNotes" => &mut keys.edit_notes,
                "editTarget" => &mut keys.edit_target,
                "editPreWait" => &mut keys.edit_pre_wait,
                "editAction" => &mut keys.edit_duration,
                "editPostWait" => &mut keys.edit_post_wait,
                "cycleContinue" => &mut keys.cycle_continue,
                "flag" => &mut keys.toggle_flag,
                "cycleTargetType" => &mut keys.cycle_target_type,
                // QLab actions the import does not read (audition): nothing to keep and nothing the
                // operator needs told.
                _ => continue,
            };
            let entry: HashMap<String, Value<'_>> = top.dict(Some(value))?.into_iter().collect();
            let get = |k: &str| entry.get(k).copied();
            let key = hotkey(
                top.number(get("keyCharacter"))?,
                [
                    top.boolean(get("shift"))?,
                    top.boolean(get("control"))?,
                    top.boolean(get("option"))?,
                    top.boolean(get("command"))?,
                ],
            );
            if key.is_none() {
                let detail = format!(
                    "The shortcut for {} uses a key openLab cannot name, so it has none.",
                    key_action(&name)
                );
                self.note_as(
                    None,
                    QlabNoteKind::Hotkey,
                    QlabNoteSeverity::Warning,
                    detail,
                );
            }
            *slot = key;
        }
        ws.settings.hotkeys = keys;
        Ok(())
    }

    // ---- Patches and video outputs -----------------------------------------------------------

    fn patches(
        &mut self,
        top: &Archive<'_>,
        settings: &HashMap<String, Value<'_>>,
        ws: &mut Workspace,
    ) -> Result<(), QlabError> {
        let audio = top.entry(settings.get("Audio").copied(), "audioOutputPatches")?;
        let values = top.array(audio)?;
        if values.len() > MAX_QLAB_PATCHES {
            return Err(QlabError::TooLarge("audio patches"));
        }
        let mut patches = Vec::new();
        for value in values {
            let Some(f) = top.fields(value)? else {
                continue;
            };
            let qlab_id = cut_id(top.string(f.get("uniqueID"))?);
            let name = cut_name(&top.string(f.get("name"))?.unwrap_or_default());
            let outputs = top
                .number(f.get("cueOutputChannels"))?
                .map_or(2, |n| n as u32)
                .clamp(1, MAX_CUE_OUTPUTS);
            let device: HashMap<String, Value<'_>> =
                top.dict(f.get("deviceDescription"))?.into_iter().collect();
            let device_outputs = top
                .number(device.get("outputChannels").copied())?
                .map_or(0, |n| n.clamp(0.0, 4096.0) as u32);
            self.report.audio_patches.push(QlabAudioPatch {
                qlab_id: qlab_id.clone(),
                name: name.clone(),
                outputs,
                system: top.boolean(f.get("useSystemDevice"))?.unwrap_or(false),
                device_uid: cut_name(
                    &top.string(device.get("deviceUID").copied())?
                        .unwrap_or_default(),
                ),
                device_name: cut_name(
                    &top.string(device.get("name").copied())?.unwrap_or_default(),
                ),
                device_outputs,
            });
            let id = PatchId(self.id());
            let matrix = Matrix::read(top, f.get("levels"), MAX_CUE_OUTPUTS, MAX_DEVICE_OUTPUTS)?;
            let mut patch = OutputPatch {
                id,
                name: name.clone(),
                master_db: matrix.db(0, 0),
                outputs: (1..=outputs)
                    .map(|i| PatchOutput {
                        name: String::new(),
                        level_db: matrix.db(i, 0),
                        mute: false,
                        polarity_inverted: false,
                        chain: Default::default(),
                    })
                    .collect(),
                crosspoints: Vec::new(),
                device_outputs: Vec::new(),
            };
            let columns = device_outputs.clamp(1, MAX_DEVICE_OUTPUTS);
            for j in 1..=columns {
                let level_db = matrix.db(0, j);
                if level_db != 0.0 {
                    patch.device_outputs.push(DeviceOutputLevel {
                        device_output: j - 1,
                        level_db,
                        mute: false,
                        solo: false,
                        chain: Default::default(),
                    });
                }
            }
            // QLab's default routing (cue output n to device output n at 0 dB) is openLab's
            // when no crosspoint is listed; anything else is listed in full, since an unlisted
            // pair is silent in QLab and mapped in openLab.
            let default = (1..=outputs).all(|i| {
                (1..=columns).all(|j| {
                    let want = if i == j { 0.0 } else { SILENCE_DB };
                    matrix.db(i, j) == want
                })
            });
            if !default {
                let cells = (outputs * columns) as usize;
                top.keep(cells * std::mem::size_of::<PatchCrosspoint>())?;
                for i in 1..=outputs {
                    for j in 1..=columns {
                        patch.crosspoints.push(PatchCrosspoint {
                            output: i - 1,
                            device_output: j - 1,
                            db: matrix.db(i, j),
                        });
                    }
                }
            }
            for (key, side) in [
                ("cueOutputEffects", "cue outputs"),
                ("patchOutputEffects", "patch outputs"),
            ] {
                let what = format!(
                    "The effects on the {side} of audio patch \u{201c}{}\u{201d}",
                    shown(&name)
                );
                self.note_effects(top, None, &what, bus_effects(top, f.get(key)));
            }
            self.patches.push((qlab_id, id, outputs));
            patches.push(patch);
        }
        if !patches.is_empty() {
            ws.patches = patches;
        } else if let Some(p) = ws.patches.first() {
            self.patches.push((String::new(), p.id, 2));
        }
        Ok(())
    }

    /// QLab's audio input patches (manual p. 107; its settings' `Mic` section): each names the
    /// system's input or a device,
    /// which this machine reads by name. None listed: the workspace has none.
    fn input_patches(
        &mut self,
        top: &Archive<'_>,
        settings: &HashMap<String, Value<'_>>,
        ws: &mut Workspace,
    ) -> Result<(), QlabError> {
        let list = top.entry(settings.get("Mic").copied(), "audioInputPatches")?;
        let values = top.array(list)?;
        if values.len() > MAX_QLAB_PATCHES {
            return Err(QlabError::TooLarge("audio input patches"));
        }
        let mut patches = Vec::new();
        for value in values {
            let Some(f) = top.fields(value)? else {
                continue;
            };
            let qlab_id = cut_id(top.string(f.get("uniqueID"))?);
            let name = cut_name(&top.string(f.get("name"))?.unwrap_or_default());
            let device: HashMap<String, Value<'_>> =
                top.dict(f.get("deviceDescription"))?.into_iter().collect();
            let device_name =
                cut_name(&top.string(device.get("name").copied())?.unwrap_or_default());
            let device = if top.boolean(f.get("useSystemDevice"))?.unwrap_or(false) {
                InputDevice::System
            } else if device_name.is_empty() {
                InputDevice::None
            } else {
                InputDevice::Named { name: device_name }
            };
            top.keep(name.len() + device.resolve(None).map_or(0, str::len))?;
            let id = InputPatchId(self.id());
            self.input_patches.push((qlab_id, id));
            patches.push(InputPatch { id, name, device });
        }
        ws.input_patches = patches;
        Ok(())
    }

    fn network_patches(
        &mut self,
        top: &Archive<'_>,
        settings: &HashMap<String, Value<'_>>,
        ws: &mut Workspace,
    ) -> Result<(), QlabError> {
        let list = top.entry(settings.get("Network").copied(), "networkPatches")?;
        let values = top.array(list)?;
        if values.len() > MAX_QLAB_PATCHES {
            return Err(QlabError::TooLarge("network patches"));
        }
        let mut patches = Vec::new();
        for value in values {
            let entry: HashMap<String, Value<'_>> = top.dict(Some(value))?.into_iter().collect();
            let data: HashMap<String, Value<'_>> =
                top.dict(entry.get("data").copied())?.into_iter().collect();
            let get = |k: &str| data.get(k).copied();
            let qlab_id = cut_id(top.string(get("uniqueID"))?);
            let name = cut_name(&top.string(get("name"))?.unwrap_or_default());
            let osc = top.string(get("deviceIdentifier"))?.as_deref() == Some(OSC_DEVICE);
            let states = top.array(get("clientStates"))?;
            let state: HashMap<String, Value<'_>> = match states.first() {
                Some(s) => top.dict(Some(*s))?.into_iter().collect(),
                None => HashMap::new(),
            };
            let sget = |k: &str| state.get(k).copied();
            let host = top.string(sget("host"))?.unwrap_or_default();
            let port = top
                .number(sget("port"))?
                .map_or(53000, |p| p.clamp(0.0, 65535.0) as u16);
            let interface = top
                .string(sget("interface"))?
                .filter(|i| !i.is_empty())
                .map(|i| cut_name(&i));
            if states.len() > 1 {
                let detail = format!(
                    "Network patch \u{201c}{name}\u{201d} has more than one destination; only the first was kept."
                );
                self.note_setting(&detail);
            }
            let id = NetworkPatchId(self.id());
            patches.push(NetworkPatch {
                id,
                name,
                host: host.chars().take(253).collect(),
                port,
                protocol: if top.boolean(sget("useTcp"))?.unwrap_or(false) {
                    NetworkProtocol::Tcp
                } else {
                    NetworkProtocol::Udp
                },
                interface,
                message: Default::default(),
            });
            self.net_patches.push((qlab_id, id, osc));
        }
        if !patches.is_empty() {
            ws.network_patches = patches;
        } else if let Some(p) = ws.network_patches.first() {
            self.net_patches.push((String::new(), p.id, true));
        }
        Ok(())
    }

    fn video(
        &mut self,
        top: &Archive<'_>,
        settings: &HashMap<String, Value<'_>>,
        ws: &mut Workspace,
    ) -> Result<(), QlabError> {
        let video: HashMap<String, Value<'_>> = top
            .dict(settings.get("Video").copied())?
            .into_iter()
            .collect();
        let routes = top.array(video.get("routes").copied())?;
        if routes.len() > MAX_ROUTES {
            return Err(QlabError::TooLarge("video outputs"));
        }
        for value in routes {
            let Some(f) = top.fields(value)? else {
                continue;
            };
            let qlab_id = cut_id(top.string(f.get("uniqueID"))?);
            let name = cut_name(&top.string(f.get("name"))?.unwrap_or_default());
            let (width, height) = size(&top.string(f.get("naturalSize"))?).unwrap_or((1920, 1080));
            let dest: HashMap<String, Value<'_>> =
                top.dict(f.get("destinationInfo"))?.into_iter().collect();
            self.report.video_outputs.push(QlabVideoOutput {
                qlab_id,
                name: name.clone(),
                screen: cut_name(&top.string(dest.get("name").copied())?.unwrap_or_default()),
                width,
                height,
            });
            let mut route = OutputRoute::new(RouteId(self.id()), name.clone(), width, height);
            let rotation = top.number(f.get("rotationDegrees"))?.unwrap_or(0.0);
            route.rotation = match rotation as i64 {
                r @ (0 | 90 | 180 | 270) if rotation.fract() == 0.0 => r as u16,
                _ => {
                    let detail = format!(
                        "Video output \u{201c}{name}\u{201d} is turned {rotation}°, which was not kept."
                    );
                    self.note(None, QlabNoteKind::Video, detail);
                    0
                }
            };
            route.scaling = match top.number(f.get("scalingMode"))?.map(|m| m as i64) {
                Some(0) => RouteScaling::Centre,
                Some(1) => RouteScaling::Stretch,
                Some(3) => RouteScaling::Fit,
                _ => RouteScaling::Fill,
            };
            if top.boolean(f.get("rear"))?.unwrap_or(false) {
                let detail = format!(
                    "Video output \u{201c}{name}\u{201d} is set for rear projection, which was not kept."
                );
                self.note(None, QlabNoteKind::Video, detail);
            }
            ws.routes.push(route);
        }
        fill_guide_colours(&mut ws.routes);
        let stages = top.array(video.get("stages").copied())?;
        if stages.len() > MAX_STAGES {
            return Err(QlabError::TooLarge("stages"));
        }
        for value in stages {
            let Some(f) = top.fields(value)? else {
                continue;
            };
            let qlab_id = cut_id(top.string(f.get("uniqueID"))?);
            let name = cut_name(&top.string(f.get("name"))?.unwrap_or_default());
            let fallback = ws
                .routes
                .first()
                .map_or((1920, 1080), |r| (r.width, r.height));
            let (width, height) = size(&top.string(f.get("size"))?)
                .or(size(&top.string(f.get("naturalSize"))?))
                .unwrap_or(fallback);
            self.report.stages.push(QlabStage {
                qlab_id: qlab_id.clone(),
                name: name.clone(),
                width,
                height,
            });
            let stage = Stage::new(StageId(self.id()), name.clone(), width, height);
            let detail = format!(
                "The regions of stage \u{201c}{name}\u{201d} were not kept; set them up in openLab."
            );
            self.note(None, QlabNoteKind::Video, detail);
            self.stages.push((qlab_id, stage.id));
            ws.stages.push(stage);
        }
        if ws.stages.is_empty() {
            // QLab's single built-in stage: one openLab stage the size of the first output,
            // shown whole on it.
            let route = ws.routes.first().map(|r| (r.id, r.width, r.height));
            let (width, height) = route.map_or((1920, 1080), |(_, w, h)| (w, h));
            let mut stage = Stage::new(StageId(self.id()), "Stage 1", width, height);
            if let Some((route, _, _)) = route {
                let (w, h) = (stage.width, stage.height);
                stage
                    .regions
                    .push(Region::whole(RegionId(self.id()), Some(route), w, h));
            }
            self.simple_stage = Some(stage.id);
            ws.stages.push(stage);
        }
        Ok(())
    }

    // ---- Cue lists and cues ----------------------------------------------------------------

    fn cue_lists(&mut self, ws: &mut Workspace) -> Result<(), QlabError> {
        let ar = self.ar;
        let root = ar.fields(ar.root()?)?.ok_or(QlabError::NotQlab)?;
        let values = ar.array(root.get("cues"))?;
        if values.len() > MAX_QLAB_LISTS {
            return Err(QlabError::TooLarge("cue lists"));
        }
        let mut lists = Vec::new();
        for value in values {
            let Some(f) = ar.fields(value)? else {
                continue;
            };
            let name = cut_name(&ar.string(f.get("name"))?.unwrap_or_default());
            let id = CueListId(self.id());
            let mut cues = self.cues(ar.array(f.get("cues"))?, 1)?;
            // A cart: its grid, and each cue's tile where the file gives one. Load repair makes
            // what is left fit (a Group in it, or a grid too small, never stops the import).
            let cart = if num(ar, &f, "groupMode")? == Some(5) {
                let side = |key| -> Result<u16, QlabError> {
                    Ok(num(ar, &f, key)?.map_or(DEFAULT_CART_SIZE, |n| {
                        n.clamp(i64::from(MIN_CART_SIZE), i64::from(MAX_CART_SIZE)) as u16
                    }))
                };
                let grid = CartGrid {
                    rows: side("cartRows")?,
                    columns: side("cartColumns")?,
                };
                self.cart_tiles(&f, grid, &mut cues)?;
                Some(grid)
            } else {
                None
            };
            let (number, settings) = self.list_settings(&f, id, &name)?;
            lists.push(CueList {
                id,
                name,
                number,
                cues,
                timecode: Default::default(),
                cart,
                settings: Box::new(settings),
            });
        }
        if !lists.is_empty() {
            ws.cue_lists = lists;
        }
        Ok(())
    }

    /// A list's or cart's number and own settings, read as a cue's are (a list is a cue in the
    /// file). Ones that cannot be read are a new list's, with a note: its cues still come.
    fn list_settings(
        &mut self,
        f: &Fields<'_>,
        id: CueListId,
        name: &str,
    ) -> Result<(Option<String>, ListSettings), QlabError> {
        let mark = self.mark();
        match self.read_list_settings(f, id) {
            Err(QlabError::Damaged(_) | QlabError::NotKeyedArchive | QlabError::NotPlist) => {
                self.roll_back(mark);
                let detail = format!(
                    "The number, notes and triggers of cue list \u{201c}{name}\u{201d} could not be \
                     read, so they were not kept."
                );
                self.note(None, QlabNoteKind::Structure, detail);
                Ok((None, ListSettings::default()))
            }
            other => other,
        }
    }

    fn read_list_settings(
        &mut self,
        f: &Fields<'_>,
        id: CueListId,
    ) -> Result<(Option<String>, ListSettings), QlabError> {
        let ar = self.ar;
        let qlab = cut_id(ar.string(f.get("uniqueID"))?);
        self.list_ids.entry(qlab).or_insert(id);
        let common = self.common(f)?;
        let number = common.number.clone();
        self.list_numbers.entry(number).or_insert(id);
        let mut cue = base_cue(CueId(uuid::Uuid::nil()), &common);
        cue.color = colour(ar.string(f.get("colorName"))?.as_deref());
        cue.flagged = ar.boolean(f.get("flagged"))?.unwrap_or(false);
        cue.armed = ar.boolean(f.get("armed"))?.unwrap_or(true);
        cue.auto_load = ar.boolean(f.get("autoLoad"))?.unwrap_or(false);
        self.triggers(f, &common, &mut cue)?;
        let number = Some(common.number).filter(|n| !n.is_empty());
        Ok((number, ListSettings::from_cue(cue)))
    }

    /// The tile of each of a cart's cues: `cartUniqueIDs` pairs a tile with a cue's unique id,
    /// the tile written as its row and column (either side of the pair may be the tile). A cue
    /// the file gives no tile on the grid, or a tile already taken, takes the first free one,
    /// in order (`place`); and a cart's cues never continue.
    fn cart_tiles(
        &mut self,
        f: &Fields<'_>,
        grid: CartGrid,
        cues: &mut [Cue],
    ) -> Result<(), QlabError> {
        let ar = self.ar;
        let mut given: HashMap<CueId, CartPosition> = HashMap::new();
        for (key, value) in ar.dict(f.get("cartUniqueIDs"))? {
            let value = ar.resolve(value)?;
            let value = match value {
                Value::Int(n) => Some(n.to_string()),
                v => ar.string(Some(v))?,
            };
            let Some(value) = value else { continue };
            let (tile, qlab) = match (tile_words(&key), tile_words(&value)) {
                (Some(tile), None) => (tile, value),
                (None, Some(tile)) => (tile, key),
                _ => continue,
            };
            if let Some(id) = self.cue_ids.get(&qlab) {
                given.insert(*id, tile);
            }
        }
        for cue in cues.iter_mut() {
            cue.continue_mode = ContinueMode::DoNotContinue;
            cue.cart_position = given.get(&cue.id).copied();
        }
        // More cues than tiles: load repair grows the grid, or opens the cart as a list.
        let _ = crate::cart::place(grid, &[], cues);
        Ok(())
    }

    fn cues(&mut self, values: Vec<Value<'_>>, depth: usize) -> Result<Vec<Cue>, QlabError> {
        let mut out = Vec::new();
        for value in values {
            if let Some(cue) = self.cue(value, depth)? {
                out.push(cue);
            }
        }
        Ok(out)
    }

    /// One cue, read whole or not at all. A cue whose data cannot be read (its own fields or
    /// anything below them) becomes a placeholder, reason damaged, and leaves nothing of what
    /// was read of it behind; its siblings and its group are unaffected. Limits stop the whole
    /// read.
    fn cue(&mut self, value: Value<'_>, depth: usize) -> Result<Option<Cue>, QlabError> {
        let mark = self.mark();
        let mut head = Head::default();
        match self.read_cue(value, depth, &mut head) {
            Err(QlabError::Damaged(_) | QlabError::NotKeyedArchive | QlabError::NotPlist) => {
                self.roll_back(mark);
                if depth > MAX_GROUP_DEPTH {
                    // Too deep to keep even as a placeholder (the check in `read_cue` may not
                    // have been reached before the damage).
                    let detail = format!(
                        "It is nested deeper than {MAX_GROUP_DEPTH} groups and was left out."
                    );
                    self.note(head.common.as_ref(), QlabNoteKind::Structure, detail);
                    if !head.counted {
                        self.count_cue()?;
                    }
                    return Ok(None);
                }
                self.damaged(head).map(Some)
            }
            other => other,
        }
    }

    fn count_cue(&mut self) -> Result<(), QlabError> {
        self.count += 1;
        if self.count > MAX_QLAB_CUES {
            return Err(QlabError::TooLarge("cues"));
        }
        self.report.cue_count = self.count as u32;
        Ok(())
    }

    fn read_cue(
        &mut self,
        value: Value<'_>,
        depth: usize,
        head: &mut Head,
    ) -> Result<Option<Cue>, QlabError> {
        let ar = self.ar;
        let Some(f) = ar.fields(value)? else {
            self.note(
                None,
                QlabNoteKind::Structure,
                "An entry in a cue list is not a cue and was left out.",
            );
            return Ok(None);
        };
        self.count_cue()?;
        head.counted = true;
        let mut common = self.common(&f)?;
        if common.qlab_id.is_empty() {
            // Every cue has one; a damaged file may not. Named so the report and choices can
            // still name it.
            common.qlab_id = format!("no-id-{}", self.count);
        }
        if self.cue_ids.contains_key(&common.qlab_id) {
            self.note(
                Some(&common),
                QlabNoteKind::Structure,
                "It appears twice in the file; the second copy was left out.",
            );
            return Ok(None);
        }
        if depth > MAX_GROUP_DEPTH {
            let detail =
                format!("It is nested deeper than {MAX_GROUP_DEPTH} groups and was left out.");
            self.note(Some(&common), QlabNoteKind::Structure, detail);
            return Ok(None);
        }
        let id = CueId(self.id());
        self.cue_ids.insert(common.qlab_id.clone(), id);
        self.cue_order.push((common.qlab_id.clone(), id));
        head.id = Some(id);
        let common = &*head.common.insert(common);
        let class = cut_bytes(&ar.class(&f)?.unwrap_or_default(), MAX_ID_BYTES);
        head.class.clone_from(&class);
        let mut cue = base_cue(id, common);
        cue.color = colour(ar.string(f.get("colorName"))?.as_deref());
        if ar.boolean(f.get("useSecondColor"))?.unwrap_or(false) {
            cue.second_color = colour(ar.string(f.get("secondColorName"))?.as_deref());
        }
        cue.flagged = ar.boolean(f.get("flagged"))?.unwrap_or(false);
        cue.armed = ar.boolean(f.get("armed"))?.unwrap_or(true);
        cue.auto_load = ar.boolean(f.get("autoLoad"))?.unwrap_or(false);
        cue.skip_if_disarmed = ar.boolean(f.get("skipIfDisarmed"))?.unwrap_or(false);
        match self.kind(&class, &f, common, id, depth)? {
            Kind::Converted(kind) => {
                self.triggers(&f, common, &mut cue)?;
                cue.kind = *kind;
                if !common.number.is_empty() && !self.numbers.contains_key(&common.number) {
                    self.numbers.insert(common.number.clone(), id);
                    self.numbers_added.push(common.number.clone());
                }
            }
            Kind::Unsupported(reason) => self.placeholder(&mut cue, common, &class, reason),
        }
        Ok(Some(cue))
    }

    /// Where the per-cue records stand, to roll a damaged cue's back to.
    fn mark(&self) -> Mark {
        Mark {
            order: self.cue_order.len(),
            numbers: self.numbers_added.len(),
            pending: self.pending.len(),
            placeholders: self.placeholders.len(),
            unsupported: self.report.unsupported.len(),
            notes: self.report.notes.len(),
            omitted: self.report.notes_omitted,
        }
    }

    /// Forgets every cue registered since `mark` (a damaged cue and what was read inside it),
    /// with their targets, placeholders and notes.
    fn roll_back(&mut self, mark: Mark) {
        for (qlab, _) in self.cue_order.drain(mark.order..) {
            self.cue_ids.remove(&qlab);
        }
        for number in self.numbers_added.drain(mark.numbers..) {
            self.numbers.remove(&number);
        }
        self.pending.truncate(mark.pending);
        self.placeholders.truncate(mark.placeholders);
        self.report.unsupported.truncate(mark.unsupported);
        self.report.notes.truncate(mark.notes);
        self.report.notes_omitted = mark.omitted;
    }

    /// The placeholder of a cue that could not be read: what was read of it, red, reason
    /// damaged.
    fn damaged(&mut self, head: Head) -> Result<Cue, QlabError> {
        if !head.counted {
            self.count_cue()?;
        }
        let common = head.common.unwrap_or_else(|| Common {
            qlab_id: format!("no-id-{}", self.count),
            number: String::new(),
            name: String::new(),
            notes: String::new(),
            pre_wait: 0.0,
            post_wait: 0.0,
            continue_mode: ContinueMode::DoNotContinue,
        });
        let id = head.id.unwrap_or_else(|| CueId(self.id()));
        self.cue_ids.insert(common.qlab_id.clone(), id);
        self.cue_order.push((common.qlab_id.clone(), id));
        let mut cue = base_cue(id, &common);
        self.placeholder(
            &mut cue,
            &common,
            &head.class,
            QlabUnsupportedReason::Damaged,
        );
        Ok(cue)
    }

    /// Makes `cue` the placeholder of an unsupported cue and lists it in the report.
    fn placeholder(
        &mut self,
        cue: &mut Cue,
        common: &Common,
        class: &str,
        reason: QlabUnsupportedReason,
    ) {
        self.report.unsupported.push(QlabUnsupported {
            qlab_id: common.qlab_id.clone(),
            number: common.number.clone(),
            name: common.name.clone(),
            qlab_type: type_words(class, reason),
            reason,
        });
        self.placeholders.push(QlabPlaceholder {
            qlab_id: common.qlab_id.clone(),
            at: Placeholder::Cue(cue.id),
        });
        cue.color = CueColor::Red;
        if cue.name.is_empty() {
            cue.name = format!("QLab {} cue (not converted)", type_words(class, reason));
        }
    }

    fn common(&mut self, f: &Fields<'_>) -> Result<Common, QlabError> {
        let ar = self.ar;
        let qlab_id = cut_id(ar.string(f.get("uniqueID"))?);
        let number = ar.string(f.get("number"))?.unwrap_or_default();
        let name = ar.string(f.get("name"))?.unwrap_or_default();
        let notes = ar.string(f.get("notes"))?.unwrap_or_default();
        let common = Common {
            qlab_id,
            number: cut_bytes(&number, MAX_CUE_NAME_BYTES),
            name: cut_bytes(&name, MAX_CUE_NAME_BYTES),
            notes: cut_bytes(&notes, MAX_CUE_NOTES_BYTES),
            pre_wait: time(ar.number(f.get("preWait"))?),
            post_wait: time(ar.number(f.get("postWait"))?),
            continue_mode: match num(ar, f, "continueMode")? {
                Some(1) => ContinueMode::AutoContinue,
                Some(2) => ContinueMode::AutoFollow,
                _ => ContinueMode::DoNotContinue,
            },
        };
        ar.keep(
            common.qlab_id.len() + common.number.len() + common.name.len() + common.notes.len(),
        )?;
        for (kept, read, what) in [
            (
                common.number.len(),
                number.len(),
                "Its number was shortened to openLab's limit.",
            ),
            (
                common.name.len(),
                name.len(),
                "Its name was shortened to openLab's limit.",
            ),
            (
                common.notes.len(),
                notes.len(),
                "Its notes were shortened to openLab's limit.",
            ),
        ] {
            if kept < read {
                self.note(Some(&common), QlabNoteKind::Truncated, what);
            }
        }
        Ok(common)
    }

    /// Hotkey, wall clock, second trigger, duck and fade-and-stop others.
    fn triggers(
        &mut self,
        f: &Fields<'_>,
        common: &Common,
        cue: &mut Cue,
    ) -> Result<(), QlabError> {
        let ar = self.ar;
        // Ticked only for a cue that has a key and uses it.
        cue.triggers.hotkey_enabled = false;
        if let Some(hot) = ar.fields(f.get("hotKey").unwrap_or(Value::Null))? {
            let key = hotkey(
                ar.number(hot.get("QLActionKeyKeyCharacter"))?,
                [
                    ar.boolean(hot.get("QLActionKeyShift"))?,
                    ar.boolean(hot.get("QLActionKeyControl"))?,
                    ar.boolean(hot.get("QLActionKeyOption"))?,
                    ar.boolean(hot.get("QLActionKeyCommand"))?,
                ],
            );
            let used = ar.boolean(f.get("useHotKey"))?.unwrap_or(false);
            let set = ar
                .number(hot.get("QLActionKeyKeyCharacter"))?
                .unwrap_or(0.0)
                != 0.0;
            if set && key.is_none() {
                self.note(
                    Some(common),
                    QlabNoteKind::Hotkey,
                    "Its hotkey uses a key openLab cannot name, so it has none.",
                );
            }
            cue.triggers.hotkey_enabled = key.is_some() && used;
            cue.triggers.hotkey = key;
        }
        let wall = &mut cue.triggers.wall_clock;
        wall.enabled = ar.boolean(f.get("useWallClock"))?.unwrap_or(false);
        wall.hours = num(ar, f, "wallHours")?.unwrap_or(0).clamp(0, 23) as u8;
        wall.minutes = num(ar, f, "wallMinutes")?.unwrap_or(0).clamp(0, 59) as u8;
        wall.seconds = num(ar, f, "wallSeconds")?.unwrap_or(0).clamp(0, 59) as u8;
        let mut days = Weekdays::NONE;
        for (key, day) in [
            ("wallSunday", Weekday::Sunday),
            ("wallMonday", Weekday::Monday),
            ("wallTuesday", Weekday::Tuesday),
            ("wallWednesday", Weekday::Wednesday),
            ("wallThursday", Weekday::Thursday),
            ("wallFriday", Weekday::Friday),
            ("wallSaturday", Weekday::Saturday),
        ] {
            days = days.with(day, ar.boolean(f.get(key))?.unwrap_or(true));
        }
        wall.days = days;
        wall.twelve_hour = num(ar, f, "wallClockMode")? == Some(1);
        cue.second_trigger = match num(ar, f, "secondTriggerAction")? {
            Some(1) => SecondTrigger::Panic,
            Some(2) => SecondTrigger::Stop,
            Some(3) => SecondTrigger::HardStop,
            Some(4) => SecondTrigger::HardStopAndRestart,
            Some(5) => SecondTrigger::Devamp,
            Some(6) => SecondTrigger::PlayNext,
            Some(7) => SecondTrigger::PlayPrevious,
            _ => SecondTrigger::Nothing,
        };
        cue.second_trigger_on_release = ar
            .boolean(f.get("secondTriggerOnRelease"))?
            .unwrap_or(false);
        cue.duck_others = DuckOthers {
            enabled: ar.boolean(f.get("duckOthers"))?.unwrap_or(false),
            db: gain_db(ar.number(f.get("duckLevel"))?.unwrap_or(1.0)),
            duration: time(ar.number(f.get("duckTime"))?),
        };
        // Stored as a boolean when off and a scope (1 to 3) when on.
        let fso = num(ar, f, "fadeAndStopOthers")?.unwrap_or(0);
        cue.fade_and_stop_others = FadeAndStopOthers {
            enabled: (1..=3).contains(&fso),
            scope: match fso {
                2 => OthersScope::List,
                3 => OthersScope::All,
                _ => OthersScope::Peers,
            },
            duration: time(ar.number(f.get("fadeAndStopOthersTime"))?),
        };
        if ar.boolean(f.get("useMIDITrigger"))?.unwrap_or(false) {
            self.note(
                Some(common),
                QlabNoteKind::Trigger,
                "Its MIDI trigger was not kept.",
            );
        }
        if ar.boolean(f.get("useTimecode"))?.unwrap_or(false) {
            self.note(
                Some(common),
                QlabNoteKind::Trigger,
                "Its timecode trigger was not kept.",
            );
        }
        Ok(())
    }

    /// The cue's kind, or why it is a placeholder.
    fn kind(
        &mut self,
        class: &str,
        f: &Fields<'_>,
        common: &Common,
        id: CueId,
        depth: usize,
    ) -> Result<Kind, QlabError> {
        let ar = self.ar;
        let target_mode = num(ar, f, "targetMode")?.unwrap_or(0);
        // 0 a cue, 1 an output patch, 2 an audio map (OSC targetMode, manual p. 570).
        let patch_target = matches!(class, "FadeCue" | "ResetCue") && target_mode == 1;
        if matches!(class, "FadeCue" | "ResetCue") && target_mode > 1 {
            return Ok(Kind::Unsupported(QlabUnsupportedReason::PatchTarget));
        }
        if !matches!(
            class,
            "AudioCue"
                | "VideoCue"
                | "MicCue"
                | "GroupCue"
                | "WaitCue"
                | "MemoCue"
                | "OSCCue"
                | "NetworkCue"
        ) && let Some(target) = ar.string(f.get("cueTargetUniqueID"))?
            && !target.is_empty()
        {
            self.pending.push(Pending::Target {
                cue: id,
                qlab: target,
            });
        }
        let kind = match class {
            "AudioCue" => self.audio(f, common)?,
            "MicCue" => self.mic(f, common)?,
            "VideoCue" => self.video_cue(f, common)?,
            "FadeCue" => self.fade(f, common, patch_target)?,
            "GroupCue" => {
                let mode = match num(ar, f, "groupMode")? {
                    Some(1) => GroupMode::StartFirstAndEnter,
                    Some(2) => GroupMode::StartFirstAndGoToNext,
                    Some(4) => GroupMode::StartRandom,
                    Some(5) => return Ok(Kind::Unsupported(QlabUnsupportedReason::Cart)),
                    Some(6) => GroupMode::Playlist {
                        loop_: ar.boolean(f.get("playlistLoop"))?.unwrap_or(false),
                        shuffle: ar.boolean(f.get("playlistShuffle"))?.unwrap_or(false),
                    },
                    _ => GroupMode::Timeline,
                };
                let crossfade = match mode {
                    GroupMode::Playlist { .. } => self.crossfade(f, common)?,
                    _ => PlaylistCrossfade::default(),
                };
                let children = self.cues(ar.array(f.get("cues"))?, depth + 1)?;
                CueKind::Group {
                    mode,
                    crossfade: Box::new(crossfade),
                    children,
                }
            }
            "StartCue" => CueKind::Start { target: None },
            "StopCue" => CueKind::Stop { target: None },
            "PauseCue" => CueKind::Pause { target: None },
            "LoadCue" => CueKind::Load {
                target: None,
                load_to_time: ar
                    .number(f.get("loadTime"))?
                    .map_or(0.0, |t| round_time(t).clamp(-MAX_TIME, MAX_TIME)),
            },
            "ResetCue" => CueKind::Reset {
                target: None,
                target_type: TargetType::Cue,
                target_patch: None,
            },
            "DevampCue" => CueKind::Devamp {
                target: None,
                start_next_cue: ar
                    .boolean(f.get("fireNextCueAtMomentLoopEnds"))?
                    .unwrap_or(false),
                stop_target_when_slice_ends: ar
                    .boolean(f.get("stopTargetWhenDone"))?
                    .unwrap_or(false),
                devamp_mode: if num(ar, f, "devampType")? == Some(2) {
                    DevampMode::LoopingCue
                } else {
                    DevampMode::CurrentSlice
                },
            },
            "GotoCue" => CueKind::GoTo { target: None },
            "ArmCue" => CueKind::Arm { target: None },
            "DisarmCue" => CueKind::Disarm { target: None },
            "TargetCue" => {
                if let Some(number) = ar.string(f.get("targetCueNumber"))?
                    && !number.is_empty()
                {
                    self.pending.push(Pending::NewTarget { cue: id, number });
                }
                CueKind::Target {
                    target: None,
                    new_target: None,
                }
            }
            "WaitCue" => CueKind::Wait {
                duration: time(ar.number(f.get("duration"))?),
            },
            "MemoCue" => CueKind::Memo,
            "OSCCue" | "NetworkCue" => match self.network(f, common)? {
                Some(kind) => kind,
                None => return Ok(Kind::Unsupported(QlabUnsupportedReason::NetworkMessage)),
            },
            _ => return Ok(Kind::Unsupported(QlabUnsupportedReason::CueType)),
        };
        let mut kind = kind;
        if patch_target {
            self.aim_at_patch(&mut kind, f, common)?;
        }
        Ok(Kind::Converted(Box::new(kind)))
    }

    /// A Fade or Reset cue aimed at an output patch: the patch the file names by its unique id
    /// (`uniqueIDForSettingsTargetMode`). One not among the converted patches leaves the cue
    /// with none (it shows broken), noted.
    fn aim_at_patch(
        &mut self,
        kind: &mut CueKind,
        f: &Fields<'_>,
        common: &Common,
    ) -> Result<(), QlabError> {
        let qlab = self.ar.string(f.get("uniqueIDForSettingsTargetMode"))?;
        let found = qlab.and_then(|q| self.patches.iter().find(|(id, _, _)| *id == q));
        let patch = found.map(|&(_, id, _)| id);
        if patch.is_none() {
            self.note(
                Some(common),
                QlabNoteKind::Target,
                "The output patch it was aimed at was not found; it has none.",
            );
        }
        if let CueKind::Fade {
            target_type,
            target_patch,
            ..
        }
        | CueKind::Reset {
            target_type,
            target_patch,
            ..
        } = kind
        {
            *target_type = TargetType::Patch;
            *target_patch = patch;
        }
        Ok(())
    }

    fn patch_for(&self, qlab: Option<String>) -> (PatchId, u32) {
        let found = qlab.and_then(|q| self.patches.iter().find(|(id, _, _)| *id == q));
        found
            .or(self.patches.first())
            .map_or((PatchId(Uuid::nil()), 2), |(_, id, n)| (*id, *n))
    }

    fn file(&mut self, f: &Fields<'_>) -> Result<Option<MediaRef>, QlabError> {
        let ar = self.ar;
        let Some(alias) = ar.fields(f.get("fileTarget").unwrap_or(Value::Null))? else {
            return Ok(None);
        };
        // A path longer than any system opens is no path.
        let path = |p: Option<String>| p.filter(|s| !s.is_empty() && s.len() <= MAX_PATH_BYTES);
        let file = QlabFile {
            relative: path(ar.string(alias.get("relativePath"))?),
            last_known: path(ar.string(alias.get("lastKnownPath"))?),
        };
        if file.relative.is_none() && file.last_known.is_none() {
            return Ok(None);
        }
        ar.keep(file.relative.as_ref().map_or(0, String::len))?;
        ar.keep(file.last_known.as_ref().map_or(0, String::len))?;
        Ok((self.media)(&file))
    }

    /// Trims, slices and loops, shared by Audio and Video cues.
    fn timing(
        &mut self,
        f: &Fields<'_>,
        common: &Common,
    ) -> Result<(f64, Option<f64>, Vec<SliceMarker>, PlayCount), QlabError> {
        let ar = self.ar;
        let start = time(ar.number(f.get("startTime"))?);
        let length = ar.number(f.get("lastSeenFileDuration"))?;
        let end = ar
            .number(f.get("endTime"))?
            .map(round_time)
            .filter(|e| *e > 0.0 && length.is_none_or(|l| *e < round_time(l)))
            .map(|e| e.min(MAX_TIME));
        let mut slices = Vec::new();
        let markers = ar.array(f.get("slices"))?;
        if markers.len() > MAX_SLICE_MARKERS {
            let detail = format!("Slice markers past openLab's {MAX_SLICE_MARKERS} were left out.");
            self.note(Some(common), QlabNoteKind::Structure, detail);
        }
        ar.keep(markers.len().min(MAX_SLICE_MARKERS) * std::mem::size_of::<SliceMarker>())?;
        for s in markers.into_iter().take(MAX_SLICE_MARKERS) {
            let Some(s) = ar.fields(s)? else {
                continue;
            };
            slices.push(SliceMarker {
                time: time(ar.number(s.get("time"))?),
                play_count: plays(ar, &s)?,
            });
        }
        let last = match ar.fields(f.get("lastSlice").unwrap_or(Value::Null))? {
            Some(s) => plays(ar, &s)?,
            None => PlayCount::ONCE,
        };
        let whole = plays(ar, f)?;
        let last = if slices.is_empty() {
            // Without markers the last slice is the whole cue; QLab keeps a count for each.
            match (whole, last) {
                (PlayCount::ONCE, last) => last,
                (whole, PlayCount::ONCE) => whole,
                (whole, _) => {
                    self.note(
                        Some(common),
                        QlabNoteKind::PlayCount,
                        "Both the whole cue and its last slice have a play count; the whole cue's was kept.",
                    );
                    whole
                }
            }
        } else {
            if whole != PlayCount::ONCE {
                self.note(
                    Some(common),
                    QlabNoteKind::PlayCount,
                    "Its whole-cue play count or loop was not kept, because it has slices.",
                );
            }
            last
        };
        Ok((start, end, slices, last))
    }

    fn audio(&mut self, f: &Fields<'_>, common: &Common) -> Result<CueKind, QlabError> {
        let ar = self.ar;
        let media = self.file(f)?;
        let (patch, outputs) = self.patch_for(ar.string(f.get("audioOutputPatchID"))?);
        let (start_time, end_time, slices, last) = self.timing(f, common)?;
        let levels = self.levels(f, common, outputs)?;
        self.audio_notes(f, common)?;
        Ok(CueKind::Audio {
            fade_shape: None,
            media,
            patch,
            start_time,
            end_time,
            fade_in: no_fade(),
            fade_out: no_fade(),
            slices,
            last_slice_play_count: last,
            levels: Box::new(levels),
            preload: false,
            rate: self.rate(f, common, "rate")?,
            preserve_pitch: ar.boolean(f.get("doPitchShift"))?.unwrap_or(false),
            effects: Default::default(),
        })
    }

    /// A Mic cue (manual pp. 186-187): its input patch, input channels (QLab's offset counts
    /// from 0), output patch, duration and level matrix, read as an Audio cue's.
    fn mic(&mut self, f: &Fields<'_>, common: &Common) -> Result<CueKind, QlabError> {
        let ar = self.ar;
        let input = ar.string(f.get("audioInputPatchID"))?.unwrap_or_default();
        let input_patch = self
            .input_patches
            .iter()
            .find(|(q, _)| !input.is_empty() && *q == input)
            .map(|(_, id)| *id);
        let (patch, outputs) = self.patch_for(ar.string(f.get("audioOutputPatchID"))?);
        let want = num(ar, f, "channels")?.unwrap_or(1);
        let channels = want.clamp(1, i64::from(MAX_MIC_CHANNELS));
        let offset = num(ar, f, "channelOffset")?.unwrap_or(0);
        let first = offset
            .saturating_add(1)
            .clamp(1, i64::from(MAX_INPUT_CHANNEL));
        if channels != want || first != offset.saturating_add(1) {
            self.note_as(
                Some(common),
                QlabNoteKind::Setting,
                QlabNoteSeverity::Error,
                format!(
                    "Its input channels were put within openLab's: {channels} from channel \
                     {first}."
                ),
            );
        }
        let levels = self.levels(f, common, outputs)?;
        self.audio_notes(f, common)?;
        Ok(CueKind::Mic {
            input_patch,
            channels: u16::try_from(channels).unwrap_or(1),
            first_channel: u16::try_from(first).unwrap_or(1),
            patch: Some(patch).filter(|p| p.0 != Uuid::nil()),
            duration: time(ar.number(f.get("duration"))?),
            levels: Box::new(levels),
            effects: Default::default(),
        })
    }

    /// A cue's playback rate under `key` (none: 1), within the range a cue may have.
    fn rate(&mut self, f: &Fields<'_>, common: &Common, key: &str) -> Result<f64, QlabError> {
        let mut rate = self.ar.number(f.get(key))?.unwrap_or(1.0);
        if crate::playback_rate::repair_rate(&mut rate) {
            self.note(
                Some(common),
                QlabNoteKind::Rate,
                "Its playback rate was out of range and was put within it.",
            );
        }
        Ok(rate)
    }

    /// Says which effects were found and not kept: none are, as how QLab stores one is not known.
    fn note_effects(
        &mut self,
        ar: &Archive<'_>,
        common: Option<&Common>,
        what: &str,
        found: FoundEffects<'_>,
    ) {
        if !found.entries.is_empty() {
            let names = effect_names(ar, &found);
            let detail = format!("{what} were not kept: {names}.");
            self.note(common, QlabNoteKind::Effects, detail);
        }
        if found.unread {
            let detail = format!("{what} could not all be read; those were not kept.");
            self.note(common, QlabNoteKind::Effects, detail);
        }
    }

    fn sound_effects(&mut self, f: &Fields<'_>, common: &Common) {
        let found = found_effects(self.ar, f.get("effects"));
        self.note_effects(self.ar, Some(common), "Its audio effects", found);
    }

    fn picture_effects(&mut self, f: &Fields<'_>, common: &Common) {
        let found = found_picture_effects(self.ar, f.get("videoEffects"));
        self.note_effects(self.ar, Some(common), "Its video effects", found);
    }

    /// Names what a Fade has of effects. Where QLab keeps the values it fades them to is not
    /// known: what stands where another cue has its effects is named as those are, and any other
    /// field called after effects that holds something is said to be there.
    fn faded_effects(&mut self, f: &Fields<'_>, common: &Common) {
        self.sound_effects(f, common);
        self.picture_effects(f, common);
        for (key, value) in f.own() {
            let key = String::from_utf8_lossy(key);
            if key == "effects"
                || key == "videoEffects"
                || !key.to_ascii_lowercase().contains("effect")
            {
                continue;
            }
            let ar = self.ar;
            // What cannot be read is still said to be there.
            if let Ok(false) = ar.charged_to(Share::EffectLists, || holds_a_list(ar, value)) {
                continue;
            }
            let detail = format!(
                "It may fade effects (\u{201c}{}\u{201d} in QLab's file); that was not kept.",
                cut_bytes(&shown(&key), MAX_EFFECT_TEXT)
            );
            self.note(Some(common), QlabNoteKind::Effects, detail);
        }
    }

    /// Says that a cue's blend mode was not kept, unless it is Normal: 0 (or none). Which mode each
    /// other number is, is not known.
    fn blend_mode(&mut self, f: &Fields<'_>, common: &Common) -> Result<(), QlabError> {
        let detail = match blend_index(self.ar, f.get("blendMode")) {
            Ok(Some(0)) => return Ok(()),
            Ok(Some(n)) => {
                format!("Its blend mode (number {n} in QLab's file) was not kept, so it is Normal.")
            }
            Ok(None) | Err(QlabError::Damaged(_)) => {
                "Its blend mode could not be read, so it is Normal.".to_owned()
            }
            Err(e) => return Err(e),
        };
        self.note(Some(common), QlabNoteKind::Video, detail);
        Ok(())
    }

    /// What an Audio cue (or a Video cue's sound) has that openLab drops.
    fn audio_notes(&mut self, f: &Fields<'_>, common: &Common) -> Result<(), QlabError> {
        let ar = self.ar;
        self.sound_effects(f, common);
        if ar.boolean(f.get("doFade"))?.unwrap_or(false) {
            self.note(
                Some(common),
                QlabNoteKind::IntegratedFade,
                "Its built-in fade was not kept.",
            );
        }
        let map = ar.string(f.get("audioMapID"))?.unwrap_or_default();
        let objects = match ar.fields(f.get("audioObjects").unwrap_or(Value::Null))? {
            Some(o) => !ar.array(o.get("audioObjects"))?.is_empty(),
            None => false,
        };
        if !map.is_empty() || objects {
            self.note(
                Some(common),
                QlabNoteKind::AudioObjects,
                "Its audio objects and audio map were not kept.",
            );
        }
        if !ar.array(f.get("muteChannels"))?.is_empty()
            || !ar.array(f.get("soloChannels"))?.is_empty()
        {
            self.note(
                Some(common),
                QlabNoteKind::LevelDropped,
                "Its mutes and solos were not kept.",
            );
        }
        Ok(())
    }

    /// An Audio cue's level matrix: row 0 column 0 is the master, row 0 column n cue output n,
    /// row i column 0 input i's level, row i column n the crosspoint from input i to output n.
    /// A cell QLab does not store is silent. The trims of the master and the cue outputs (QLab's
    /// Trim tab) are the cue's trims; a trim QLab keeps on an input or a crosspoint, which openLab
    /// has none of, folds into that cell's level.
    fn levels(
        &mut self,
        f: &Fields<'_>,
        common: &Common,
        outputs: u32,
    ) -> Result<CueLevels, QlabError> {
        let matrix = Matrix::read(self.ar, f.get("levels"), MAX_CHANNELS, MAX_CUE_OUTPUTS)?;
        let outputs = outputs.min(MAX_CUE_OUTPUTS);
        let mut output_trim_db: Vec<f64> = (1..=outputs).map(|n| matrix.trim_db(0, n)).collect();
        while output_trim_db.last() == Some(&0.0) {
            output_trim_db.pop();
        }
        let mut levels = CueLevels {
            master_db: matrix.level_db(0, 0),
            outputs: (1..=outputs)
                .map(|n| CueOutput {
                    db: matrix.level_db(0, n),
                    mute: false,
                })
                .collect(),
            crosspoints: Vec::new(),
            gangs: Vec::new(),
            input_db: Vec::new(),
            trim_db: matrix.trim_db(0, 0),
            output_trim_db,
        };
        let mut folded = false;
        let mut inputs = 0;
        for input in 1..=MAX_INPUT_ROWS.min(MAX_CHANNELS) {
            folded |= matrix.trimmed_at(input, 0);
            for output in 1..=outputs {
                let gain = matrix.gain(input, output);
                if gain <= 0.0 {
                    continue;
                }
                folded |= matrix.trimmed_at(input, output);
                inputs = input;
                levels.crosspoints.push(Crosspoint {
                    input: input - 1,
                    output: output - 1,
                    db: gain_db(gain),
                    mute: false,
                });
            }
            if matrix.stored(input, 0) {
                inputs = inputs.max(input);
            }
        }
        // Each input up to the last one that is routed or set; one QLab stores no cell for is
        // silent, as every cell it leaves out is.
        levels.input_db = (1..=inputs).map(|i| gain_db(matrix.gain(i, 0))).collect();
        while levels.input_db.last() == Some(&0.0) {
            levels.input_db.pop();
        }
        if folded {
            self.note(
                Some(common),
                QlabNoteKind::LevelFolded,
                "Its trims of inputs or crosspoints were folded into their levels.",
            );
        }
        self.ar.keep(
            levels.outputs.len() * std::mem::size_of::<CueOutput>()
                + levels.crosspoints.len() * std::mem::size_of::<Crosspoint>()
                + (levels.input_db.len() + levels.output_trim_db.len())
                    * std::mem::size_of::<f64>(),
        )?;
        let mut dropped_gang = false;
        for (_, cells) in matrix.gangs {
            let members: Vec<u32> = cells
                .iter()
                .filter(|(row, col)| *row == 0 && (1..=outputs).contains(col))
                .map(|(_, col)| col - 1)
                .collect();
            dropped_gang |= members.len() != cells.len();
            if members.len() >= 2 {
                self.ar
                    .keep(members.len() * 4 + std::mem::size_of::<Vec<u32>>())?;
                levels.gangs.push(members);
            }
        }
        if dropped_gang {
            self.note(
                Some(common),
                QlabNoteKind::LevelDropped,
                "Its gangs of the master or crosspoints were not kept; openLab gangs only cue outputs.",
            );
        }
        Ok(levels)
    }

    fn fade(
        &mut self,
        f: &Fields<'_>,
        common: &Common,
        patch_target: bool,
    ) -> Result<CueKind, QlabError> {
        let ar = self.ar;
        self.faded_effects(f, common);
        let mut patch_levels = PatchFadeLevels::default();
        let fade = ar.fields(f.get("fade").unwrap_or(Value::Null))?;
        let relative = num(ar, f, "mode")? == Some(1);
        let mut levels = FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: None,
            output_db: Vec::new(),
            crosspoints: Vec::new(),
        };
        let mut curve = FadeCueCurve::default();
        // QLab's fade types: 1 a curve, 2 a 2D path (OSC fadeType, manual p. 550). Where a
        // path's points are kept in the file is not known, so a path Fade fades along its curve.
        let path_type = |fields: Option<&Fields<'_>>| -> Result<bool, QlabError> {
            Ok(match fields {
                Some(fields) => num(ar, fields, "fadeType")? == Some(2),
                None => false,
            })
        };
        if path_type(Some(f))? || path_type(fade.as_ref())? {
            self.note(
                Some(common),
                QlabNoteKind::Video,
                "Its path was not kept; it fades along its curve.",
            );
        }
        if let Some(fade) = &fade {
            let mut input_levels = false;
            for (_, entry) in ar.dict(fade.get("entries"))? {
                let Some(e) = ar.fields(entry)? else {
                    continue;
                };
                if !ar.boolean(e.get("live"))?.unwrap_or(false) {
                    continue;
                }
                let row = cell_index(ar.number(e.get("row"))?);
                let col = cell_index(ar.number(e.get("column"))?);
                let db = gain_db(ar.number(e.get("endValue"))?.unwrap_or(0.0));
                if patch_target {
                    // Aimed at a patch: the cells of its routing matrix, laid out as the
                    // patch's own `levels` are (rows its cue outputs, columns device outputs).
                    patch_fade_cell(&mut patch_levels, row, col, db);
                    continue;
                }
                match (row, col) {
                    (Some(0), Some(0)) => levels.master_db = Some(db),
                    (Some(0), Some(c)) if (1..=MAX_CUE_OUTPUTS).contains(&c) => {
                        let at = (c - 1) as usize;
                        if levels.output_db.len() <= at {
                            levels.output_db.resize(at + 1, None);
                        }
                        if let Some(slot) = levels.output_db.get_mut(at) {
                            *slot = Some(db);
                        }
                    }
                    // An input level: at most 0 dB, for the inputs a cue can have.
                    (Some(r), Some(0)) if (1..=MAX_CHANNELS).contains(&r) => {
                        let at = (r - 1) as usize;
                        if levels.input_db.len() <= at {
                            levels.input_db.resize(at + 1, None);
                        }
                        if let Some(slot) = levels.input_db.get_mut(at) {
                            *slot = Some(db.min(0.0));
                        }
                    }
                    (Some(r), Some(0)) if r >= 1 => input_levels = true,
                    (Some(r), Some(c))
                        if (1..=MAX_CHANNELS).contains(&r)
                            && (1..=MAX_CUE_OUTPUTS).contains(&c) =>
                    {
                        levels.crosspoints.push(FadeCrosspoint {
                            input: r - 1,
                            output: c - 1,
                            db,
                        });
                    }
                    _ => {}
                }
            }
            if input_levels {
                self.note(
                    Some(common),
                    QlabNoteKind::LevelDropped,
                    "The input levels it fades past the 64th input were not kept.",
                );
            }
            curve = self.curve(fade, f, common)?;
        }
        // One value a cell: a file listing a cell twice keeps the last.
        levels.crosspoints.reverse();
        levels.crosspoints.sort_by_key(|c| (c.input, c.output));
        levels.crosspoints.dedup_by_key(|c| (c.input, c.output));
        patch_levels.crosspoints.reverse();
        patch_levels.crosspoints.sort_by_key(PatchCrosspoint::key);
        patch_levels.crosspoints.dedup_by_key(|c| c.key());
        ar.keep(
            (patch_levels.output_db.len() + patch_levels.device_output_db.len())
                * std::mem::size_of::<Option<f64>>()
                + patch_levels.crosspoints.len() * std::mem::size_of::<PatchCrosspoint>(),
        )?;
        ar.keep(
            (levels.output_db.len() + levels.input_db.len()) * std::mem::size_of::<Option<f64>>()
                + levels.crosspoints.len() * std::mem::size_of::<FadeCrosspoint>(),
        )?;
        // QLab's rotation types: 0 a 3D orientation, 1 to 3 one axis (OSC, manual p. 552). A 3D
        // orientation is kept in `quaternion`, in a form not known: with none set it is upright;
        // with one set, or a file with no rotation type, the turn about Z its `rotation` gives
        // is kept, as before rotation types.
        let quaternion = !matches!(
            ar.resolve(f.get("quaternion").unwrap_or(Value::Null))?,
            Value::Null
        );
        let rotation_type = match num(ar, f, "rotationType")? {
            Some(1) => RotationType::X,
            Some(2) => RotationType::Y,
            Some(0) if !quaternion => RotationType::Orientation,
            _ => RotationType::Z,
        };
        if quaternion {
            self.note(
                Some(common),
                QlabNoteKind::Video,
                "Its 3D rotation was not kept; it turns about Z only.",
            );
        }
        let geometry = FadeGeometry {
            fade_opacity: ar.boolean(f.get("doOpacity"))?.unwrap_or(false),
            opacity: ar.number(f.get("opacity"))?.unwrap_or(1.0).clamp(0.0, 1.0),
            fade_translation: ar.boolean(f.get("doTranslation"))?.unwrap_or(false),
            translation: Pair {
                x: ar.number(f.get("translationX"))?.unwrap_or(0.0),
                y: ar.number(f.get("translationY"))?.unwrap_or(0.0),
            },
            fade_scale: ar.boolean(f.get("doScale"))?.unwrap_or(false),
            scale: Pair {
                x: ar.number(f.get("scaleX"))?.unwrap_or(1.0),
                y: ar.number(f.get("scaleY"))?.unwrap_or(1.0),
            },
            scale_locked: ar.boolean(f.get("preserveAspectRatio"))?.unwrap_or(true),
            fade_rotation: ar.boolean(f.get("doRotation"))?.unwrap_or(false),
            rotation_type,
            orientation: Orientation::UPRIGHT,
            rotation: ar.number(f.get("rotation"))?.unwrap_or(0.0),
        };
        let rate = Box::new(FadeRate {
            on: ar.boolean(f.get("doRate"))?.unwrap_or(false),
            to: self.rate(f, common, "rate")?,
        });
        Ok(CueKind::Fade {
            picture_effects: Default::default(),
            target: None,
            duration: time(ar.number(f.get("duration"))?),
            curve,
            levels,
            stop_target_when_done: ar.boolean(f.get("stopTargetWhenDone"))?.unwrap_or(false),
            mode: if relative {
                FadeMode::Relative
            } else {
                FadeMode::Absolute
            },
            geometry: Box::new(geometry),
            path: Box::default(),
            target_type: TargetType::Cue,
            target_patch: None,
            patch_levels: Box::new(patch_levels),
            rate,
            effects: Default::default(),
        })
    }

    /// The Fade's curve. QLab stores a shape for rising levels (`upShape`) and one for falling
    /// levels (`downShape`), each with its type, parameter and points, and the audio domain
    /// (0 slider, 1 decibel, 2 linear). A value openLab cannot hold is noted and the default
    /// takes its place.
    fn curve(
        &mut self,
        fade: &Fields<'_>,
        f: &Fields<'_>,
        common: &Common,
    ) -> Result<FadeCueCurve, QlabError> {
        let ar = self.ar;
        let audio_domain = match num(ar, f, "audioDomain")? {
            None | Some(0) => AudioDomain::Slider,
            Some(1) => AudioDomain::Decibel,
            Some(2) => AudioDomain::Linear,
            Some(_) => {
                self.note(
                    Some(common),
                    QlabNoteKind::FadeCurve,
                    "Its audio domain is one openLab does not have, so it uses the slider domain.",
                );
                AudioDomain::Slider
            }
        };
        let shapes = ar.fields(fade.get("shapes").unwrap_or(Value::Null))?;
        let (rising, falling) = match &shapes {
            Some(s) => (shape(ar, s, "upShape")?, shape(ar, s, "downShape")?),
            None => (Some(CurveShape::default()), Some(CurveShape::default())),
        };
        let (Some(rising), Some(falling)) = (rising, falling) else {
            self.note(
                Some(common),
                QlabNoteKind::FadeCurve,
                "Its curve shape is one openLab cannot hold, so it uses the S-curve.",
            );
            return Ok(FadeCueCurve {
                audio_domain,
                ..Default::default()
            });
        };
        ar.keep((rising.points.len() + falling.points.len()) * std::mem::size_of::<CurvePoint>())?;
        Ok(FadeCueCurve {
            audio_domain,
            rising,
            falling,
        })
    }

    /// A playlist's crossfade: the switch, the time, and one fade object each for the fall and
    /// the rise. What cannot be read or held is the default, with a note.
    fn crossfade(
        &mut self,
        f: &Fields<'_>,
        common: &Common,
    ) -> Result<PlaylistCrossfade, QlabError> {
        let ar = self.ar;
        let mut crossfade = PlaylistCrossfade {
            on: ar.boolean(f.get("playlistCrossfade"))?.unwrap_or(false),
            ..PlaylistCrossfade::default()
        };
        if let Some(value) = f.get("playlistCrossfadeDuration") {
            match ar.number(Some(value))?.filter(|t| t.is_finite()) {
                Some(time) => {
                    crossfade.duration = round_time(time).clamp(0.0, MAX_TIME);
                    if !(0.0..=MAX_TIME).contains(&time) {
                        let held = crossfade.duration;
                        let detail =
                            format!("Its crossfade time was out of range, so it is {held} s.");
                        self.note(Some(common), QlabNoteKind::Crossfade, detail);
                    }
                }
                None => self.note(
                    Some(common),
                    QlabNoteKind::Crossfade,
                    "Its crossfade time could not be read, so it is 3 s.",
                ),
            }
        }
        crossfade.fade_out =
            self.crossfade_side(f, common, "playlistOutFade", "downShape", "fall")?;
        crossfade.fade_in = self.crossfade_side(f, common, "playlistInFade", "upShape", "rise")?;
        Ok(crossfade)
    }

    /// One side of a crossfade from the shape `shape_key` of the fade object `key`. Its first and
    /// last points are where in the time it begins and ends; openLab's points are parts of the
    /// stretch between them.
    fn crossfade_side(
        &mut self,
        f: &Fields<'_>,
        common: &Common,
        key: &str,
        shape_key: &str,
        word: &str,
    ) -> Result<CrossfadeSide, QlabError> {
        let ar = self.ar;
        let Some(value) = f.get(key) else {
            return Ok(CrossfadeSide::default());
        };
        let read = || -> Result<Option<Option<RawShape>>, QlabError> {
            if matches!(ar.resolve(value)?, Value::Null) {
                return Ok(Some(None));
            }
            let Some(fade) = ar.fields(value)? else {
                return Ok(None);
            };
            let Some(shapes) = ar.fields(fade.get("shapes").unwrap_or(Value::Null))? else {
                return Ok(None);
            };
            raw_shape(ar, &shapes, shape_key)
        };
        let raw = match read() {
            Ok(Some(None)) => return Ok(CrossfadeSide::default()),
            Ok(Some(Some(raw))) => Some(raw),
            Ok(None) | Err(QlabError::Damaged(_)) => None,
            Err(e) => return Err(e),
        };
        let mut side = CrossfadeSide::default();
        let held = raw.and_then(|mut raw| {
            // The ends: none listed, the whole time; one alone is no curve.
            if !raw.points.is_empty() {
                if raw.points.len() < 2 {
                    return None;
                }
                let (start, _) = raw.points.remove(0);
                let (end, _) = raw.points.pop()?;
                if 0.0 <= start && start < end && end <= 1.0 {
                    (side.start, side.end) = (start, end);
                } else {
                    return Some((raw, true));
                }
            }
            Some((raw, false))
        });
        let shape = held.and_then(|(raw, ends_bad)| {
            let span = side.end - side.start;
            let shape = CurveShape {
                kind: raw.kind,
                parameter: raw.parameter,
                points: (raw.points.iter())
                    .map(|&(t, v)| CurvePoint {
                        t: (t - side.start) / span,
                        v,
                    })
                    .collect(),
            };
            if ends_bad {
                let detail = format!(
                    "Its crossfade's {word} begins and ends the wrong way round, so it takes the \
                     whole time."
                );
                self.note(Some(common), QlabNoteKind::Crossfade, detail);
            }
            shape.is_valid().then_some(shape)
        });
        match shape {
            Some(shape) => {
                ar.keep(shape.points.len() * std::mem::size_of::<CurvePoint>())?;
                side.shape = shape;
            }
            None => {
                let detail = format!(
                    "Its crossfade's {word} curve could not be read, so it is the S-curve."
                );
                self.note(Some(common), QlabNoteKind::Crossfade, detail);
            }
        }
        Ok(side)
    }

    fn network(&mut self, f: &Fields<'_>, common: &Common) -> Result<Option<CueKind>, QlabError> {
        let ar = self.ar;
        let qlab_patch = ar.string(f.get("networkPatchID"))?;
        let found = qlab_patch
            .as_ref()
            .and_then(|q| self.net_patches.iter().find(|(id, _, _)| id == q))
            .or(self.net_patches.first());
        let Some((_, destination, osc)) = found.cloned() else {
            return Ok(None);
        };
        let read = ar.string(f.get("oscString"))?.unwrap_or_default();
        if !osc || read.trim().is_empty() {
            return Ok(None);
        }
        let message = cut_bytes(&read, MAX_NETWORK_STRING_BYTES);
        let (address, mut args) = parse_osc(&message);
        if message.len() < read.len() || args.len() > MAX_NETWORK_ARGS {
            args.truncate(MAX_NETWORK_ARGS);
            self.note_as(
                Some(common),
                QlabNoteKind::Truncated,
                QlabNoteSeverity::Error,
                "Its OSC message was shortened to openLab's limit.",
            );
        }
        ar.keep(message.len() + args.len() * std::mem::size_of::<OscArg>())?;
        let values = ar.dict(f.get("allParameterValues"))?;
        for (key, value) in values {
            if key == OSC_DEVICE
                && ar
                    .boolean(ar.entry(Some(value), "f53.custom.fadeEnabled")?)?
                    .unwrap_or(false)
            {
                self.note(
                    Some(common),
                    QlabNoteKind::Rate,
                    "Its OSC parameter fade was not kept.",
                );
            }
        }
        let send = self.network_send(f, common, &address, &args)?;
        Ok(Some(CueKind::Network {
            destination,
            address,
            args,
            send: Box::new(send),
        }))
    }

    /// A Network cue's duration, fade, rate, values and number type (`duration`, `fadeType` 0 no
    /// fade / 1 one value / 2 two, `fps`, `startValue`, `endValue`, `fadingFloats`, and the
    /// `upShape` of its `fade`). A fade whose message lacks its token becomes a resend, as
    /// openLab would show it broken; a 2D fade comes without its path, how QLab writes its points
    /// not being known, so it is broken until one is drawn. Values outside openLab's ranges are put at
    /// their nearest end.
    fn network_send(
        &mut self,
        f: &Fields<'_>,
        common: &Common,
        address: &str,
        args: &[OscArg],
    ) -> Result<NetworkSend, QlabError> {
        let ar = self.ar;
        let mut send = NetworkSend {
            duration: time(ar.number(f.get("duration"))?),
            ..NetworkSend::default()
        };
        if let Some(fps) = ar.number(f.get("fps"))?.filter(|n| n.is_finite()) {
            send.fps = fps.round().clamp(0.0, f64::from(u32::MAX)) as u32;
        }
        send.fade_type = match num(ar, f, "fadeType")? {
            Some(1) => NetworkFadeType::Fade1d,
            Some(2) => NetworkFadeType::Fade2d,
            _ => NetworkFadeType::None,
        };
        send.fade_from = ar.number(f.get("startValue"))?.unwrap_or(0.0);
        send.fade_to = ar.number(f.get("endValue"))?.unwrap_or(1.0);
        if !ar.boolean(f.get("fadingFloats"))?.unwrap_or(true) {
            send.number_type = NetworkNumberType::Integers;
        }
        if send.fade_type != NetworkFadeType::None && send.check(address, args).is_err() {
            let mut plain = send.clone();
            plain.fade_type = NetworkFadeType::None;
            if plain.check(address, args).is_ok() {
                self.note_as(
                    Some(common),
                    QlabNoteKind::FadeCurve,
                    QlabNoteSeverity::Error,
                    "Its message has no place for the fade's value, so it resends the message over its duration instead of fading.",
                );
                send.fade_type = NetworkFadeType::None;
            }
        }
        if send.fade_type == NetworkFadeType::Fade2d {
            self.note_as(
                Some(common),
                QlabNoteKind::FadeCurve,
                QlabNoteSeverity::Error,
                "Its 2D fade's path was not kept, so it does not play until a path is drawn on its Settings tab.",
            );
        } else if send.fade_type == NetworkFadeType::Fade1d {
            let fade = ar.fields(f.get("fade").unwrap_or(Value::Null))?;
            let shapes = match &fade {
                Some(fade) => ar.fields(fade.get("shapes").unwrap_or(Value::Null))?,
                None => None,
            };
            if let Some(shapes) = shapes {
                match shape(ar, &shapes, "upShape")? {
                    Some(s) if matches!(s.kind, CurveType::Linear | CurveType::Custom) => {
                        send.fade_curve = s;
                    }
                    _ => self.note(
                        Some(common),
                        QlabNoteKind::FadeCurve,
                        "Its fade's curve shape is one openLab cannot hold, so it uses a straight line.",
                    ),
                }
            }
        }
        for field in send.repair() {
            self.note(
                Some(common),
                QlabNoteKind::Truncated,
                format!("Its {field} was outside openLab's range and was set to the nearest allowed value."),
            );
        }
        Ok(send)
    }

    fn video_cue(&mut self, f: &Fields<'_>, common: &Common) -> Result<CueKind, QlabError> {
        let ar = self.ar;
        let media = self.file(f)?;
        let viewport = ar.string(f.get("viewportID"))?.unwrap_or_default();
        let stage = if viewport.is_empty() {
            self.simple_stage
        } else {
            self.stages
                .iter()
                .find(|(q, _)| *q == viewport)
                .map(|(_, id)| *id)
        };
        let (start_time, end_time, slices, last) = self.timing(f, common)?;
        let number =
            |key: &str| -> Result<f64, QlabError> { Ok(ar.number(f.get(key))?.unwrap_or(0.0)) };
        let geometry = VideoGeometry {
            fill_stage: ar.boolean(f.get("fullScreen"))?.unwrap_or(true),
            fill_style: match num(ar, f, "fillStyle")? {
                Some(1) => FillStyle::Fill,
                Some(2) => FillStyle::Stretch,
                _ => FillStyle::Fit,
            },
            translation: Pair {
                x: number("translationX")?,
                y: number("translationY")?,
            },
            scale: Pair {
                x: ar.number(f.get("scaleX"))?.unwrap_or(1.0),
                y: ar.number(f.get("scaleY"))?.unwrap_or(1.0),
            },
            scale_locked: ar.boolean(f.get("preserveAspectRatio"))?.unwrap_or(true),
            orientation: Orientation::UPRIGHT,
            crop: Crop {
                top: number("cropTop")?,
                bottom: number("cropBottom")?,
                left: number("cropLeft")?,
                right: number("cropRight")?,
            },
            anchor: Pair {
                x: number("originX")?,
                y: number("originY")?,
            },
            opacity: ar.number(f.get("opacity"))?.unwrap_or(1.0),
            layer: ar.number(f.get("layer"))?.map_or(MAX_CUE_LAYER, |l| {
                l.clamp(0.0, f64::from(MAX_CUE_LAYER)) as u16
            }),
            smooth: ar.boolean(f.get("antialias"))?.unwrap_or(true),
        };
        if !matches!(
            ar.resolve(f.get("quaternion").unwrap_or(Value::Null))?,
            Value::Null
        ) {
            self.note(
                Some(common),
                QlabNoteKind::Video,
                "Its rotation was not kept.",
            );
        }
        self.blend_mode(f, common)?;
        self.picture_effects(f, common);
        let rate = self.rate(f, common, "rate")?;
        let mut preserve_pitch = ar.boolean(f.get("doPitchShift"))?;
        let mut sound = VideoSound::default();
        if let Some(audio) = ar.fields(f.get("audioCue").unwrap_or(Value::Null))? {
            let (patch, outputs) = self.patch_for(ar.string(audio.get("audioOutputPatchID"))?);
            sound.patch = Some(patch);
            sound.levels = self.levels(&audio, common, outputs)?;
            self.audio_notes(&audio, common)?;
            // The switch may sit on the cue or on the sound inside it.
            if preserve_pitch.is_none() {
                preserve_pitch = ar.boolean(audio.get("doPitchShift"))?;
            }
        }
        let duration = ar
            .number(f.get("duration"))?
            .filter(|d| *d > 0.0)
            .map(round_time);
        Ok(CueKind::Video {
            picture: Default::default(),
            media,
            stage,
            duration: duration.map(|d| d.min(MAX_TIME)),
            geometry,
            timing: Box::new(VideoTiming {
                start_time,
                end_time,
                fade_in: no_fade(),
                fade_out: no_fade(),
                slices,
                last_slice_play_count: last,
                hold_at_end: ar.boolean(f.get("holdLastFrame"))?.unwrap_or(false),
                rate,
                preserve_pitch: preserve_pitch.unwrap_or(false),
            }),
            sound: Box::new(sound),
        })
    }

    /// Points every target at its converted cue, list or cart; a target that did not convert
    /// becomes none.
    fn resolve_targets(&mut self, ws: &mut Workspace) {
        for pending in std::mem::take(&mut self.pending) {
            let (cue, found) = match &pending {
                Pending::Target { cue, qlab } => (*cue, named(&self.cue_ids, &self.list_ids, qlab)),
                Pending::NewTarget { cue, number } => {
                    (*cue, named(&self.numbers, &self.list_numbers, number))
                }
            };
            let Some(target) = ws.find_cue_mut(cue) else {
                continue;
            };
            match (&pending, found) {
                (Pending::Target { .. }, Some(t)) => {
                    target.kind.set_target(Some(t));
                }
                (Pending::NewTarget { .. }, Some(t)) => {
                    if let CueKind::Target { new_target, .. } = &mut target.kind {
                        *new_target = Some(t);
                    }
                }
                (_, None) => {
                    let note = QlabNote {
                        qlab_id: self
                            .cue_order
                            .iter()
                            .find(|(_, id)| *id == cue)
                            .map(|(q, _)| q.clone()),
                        number: target.number.clone().unwrap_or_default(),
                        name: target.name.clone(),
                        kind: QlabNoteKind::Target,
                        severity: QlabNoteKind::Target.severity(),
                        detail: "Its target is not in the file, so it has none.".to_owned(),
                    };
                    if self.report.notes.len() < super::MAX_QLAB_NOTES {
                        self.report.notes.push(note);
                    } else {
                        self.report.notes_omitted = self.report.notes_omitted.saturating_add(1);
                    }
                }
            }
        }
    }
}

/// Most effects one note names; it counts the rest.
const MAX_EFFECTS_NAMED: usize = 8;
/// Longest text of an effect a note shows, bytes.
const MAX_EFFECT_TEXT: usize = 48;
/// Most texts a note shows of one effect.
const MAX_EFFECT_TEXTS: usize = 2;
/// Most values looked through for an effect's texts.
const MAX_EFFECT_VALUES: usize = 64;

/// What stands where effects do.
#[derive(Default)]
struct FoundEffects<'a> {
    entries: Vec<Value<'a>>,
    /// Entries past those held: they are only counted.
    more: usize,
    /// Something there is damaged or not a list, or there is too much to look through.
    unread: bool,
}

impl<'a> FoundEffects<'a> {
    fn of(entries: Result<Option<Vec<Value<'a>>>, QlabError>) -> Self {
        match entries {
            Ok(Some(entries)) => Self {
                entries,
                more: 0,
                unread: false,
            },
            Ok(None) | Err(_) => Self {
                entries: Vec::new(),
                more: 0,
                unread: true,
            },
        }
    }
}

impl<'a> FoundEffects<'a> {
    /// Takes the entries of one more list, holding no more than a note names: many buses of a
    /// file may point at one long list.
    fn hold(&mut self, entries: &[Value<'a>]) {
        let room = MAX_EFFECTS_NAMED.saturating_sub(self.entries.len());
        self.entries.extend(entries.iter().take(room));
        self.more = self.more.saturating_add(entries.len().saturating_sub(room));
    }
}

/// The members of a list, none for nothing at all; `None` for anything else.
fn list_members<'a>(
    ar: &Archive<'a>,
    value: Option<Value<'a>>,
) -> Result<Option<Vec<Value<'a>>>, QlabError> {
    let value = ar.resolve(value.unwrap_or(Value::Null))?;
    if matches!(value, Value::Null) {
        return Ok(Some(Vec::new()));
    }
    let Some(fields) = ar.fields(value)? else {
        return Ok(None);
    };
    match (fields.get("NS.keys"), fields.get("NS.objects")) {
        (None, Some(_)) => ar.array(Some(value)).map(Some),
        _ => Ok(None),
    }
}

fn found_effects<'a>(ar: &Archive<'a>, value: Option<Value<'a>>) -> FoundEffects<'a> {
    FoundEffects::of(ar.charged_to(Share::EffectLists, || list_members(ar, value)))
}

/// As [`found_effects`], for a cue's `videoEffects`: an object with the list in it.
fn found_picture_effects<'a>(ar: &Archive<'a>, value: Option<Value<'a>>) -> FoundEffects<'a> {
    FoundEffects::of(ar.charged_to(Share::EffectLists, || {
        let entries = match ar.fields(value.unwrap_or(Value::Null))? {
            Some(fields) => fields.get("effectEntries"),
            None => None,
        };
        list_members(ar, entries.or(value))
    }))
}

/// As [`found_effects`], for one side of a patch: a list of objects each with its `effects`.
fn bus_effects<'a>(ar: &Archive<'a>, value: Option<Value<'a>>) -> FoundEffects<'a> {
    let buses = found_effects(ar, value);
    let mut found = FoundEffects {
        unread: buses.unread,
        ..Default::default()
    };
    for bus in buses.entries {
        let one = FoundEffects::of(ar.charged_to(Share::EffectLists, || {
            if matches!(ar.resolve(bus)?, Value::Null) {
                return Ok(Some(Vec::new()));
            }
            match ar.fields(bus)? {
                Some(fields) => list_members(ar, fields.get("effects")),
                None => Ok(None),
            }
        }));
        found.unread |= one.unread;
        found.hold(&one.entries);
    }
    found
}

/// The number of a cue's blend mode: 0 for none; `None` when there is something else.
fn blend_index(ar: &Archive<'_>, value: Option<Value<'_>>) -> Result<Option<i64>, QlabError> {
    let value = ar.resolve(value.unwrap_or(Value::Null))?;
    if matches!(value, Value::Null) {
        return Ok(Some(0));
    }
    if let Some(blend) = ar.fields(value)? {
        return num(ar, &blend, "index");
    }
    Ok(match value {
        Value::Int(n) => Some(n),
        _ => None,
    })
}

/// `text` without the characters that would hide or turn round what a note says.
fn shown(text: &str) -> String {
    (text.chars())
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .collect()
}

/// The effects in `entries` as a note lists them, in order. How many are not named is said: those
/// past the most a note names, and all once the work an import may do for names is spent.
fn effect_names(ar: &Archive<'_>, found: &FoundEffects<'_>) -> String {
    let entries = &found.entries;
    let mut names = Vec::new();
    for entry in entries.iter().take(MAX_EFFECTS_NAMED) {
        names.push(
            match ar.charged_to(Share::EffectNames, || effect_name(ar, *entry)) {
                Ok(Some(name)) => name,
                Err(QlabError::TooComplex) => break,
                Ok(None) | Err(_) => "one without a readable name".to_owned(),
            },
        );
    }
    let left = entries.len() - names.len() + found.more;
    match (names.is_empty(), left) {
        (_, 0) => names.join(", "),
        (true, _) => format!("{left}, not named here"),
        (false, _) => format!("{} and {left} not named here", names.join(", ")),
    }
}

/// What the file says of one effect. Which field has its name is not known, so it is the first
/// short texts found in it, those nearest its top first, else its class.
fn effect_name(ar: &Archive<'_>, entry: Value<'_>) -> Result<Option<String>, QlabError> {
    let mut texts: Vec<String> = Vec::new();
    let mut queue = VecDeque::from([entry]);
    let mut left = MAX_EFFECT_VALUES;
    while let Some(value) = queue.pop_front() {
        let value = ar.resolve(value)?;
        // A long text (a plug-in's settings, say) is not copied only to be passed over.
        if matches!(value, Value::Ascii(b) | Value::Utf16(b) if b.len() > 4 * MAX_EFFECT_TEXT) {
            continue;
        }
        if let Some(text) = ar.string(Some(value))? {
            let text = shown(&text);
            let text = text.trim();
            if !text.is_empty()
                && text.len() <= MAX_EFFECT_TEXT
                && Uuid::parse_str(text).is_err()
                && !texts.iter().any(|t| t == text)
            {
                texts.push(text.to_owned());
                if texts.len() == MAX_EFFECT_TEXTS {
                    break;
                }
            }
            continue;
        }
        for member in members(ar, value)? {
            if left == 0 {
                break;
            }
            left -= 1;
            queue.push_back(member);
        }
    }
    if !texts.is_empty() {
        return Ok(Some(format!("\u{201c}{}\u{201d}", texts.join(" / "))));
    }
    let class = match ar.fields(entry)? {
        Some(fields) => ar.class(&fields)?,
        None => None,
    };
    Ok(class
        .map(|c| cut_bytes(&shown(&c), MAX_EFFECT_TEXT))
        .filter(|c| !c.is_empty() && !c.starts_with("NS"))
        .map(|c| format!("\u{201c}{c}\u{201d}")))
}

/// The values directly inside a list, a dictionary or an object; none for anything else.
fn members<'a>(ar: &Archive<'a>, value: Value<'a>) -> Result<Vec<Value<'a>>, QlabError> {
    let Some(fields) = ar.fields(value)? else {
        return Ok(Vec::new());
    };
    if fields.get("NS.keys").is_some() {
        let entries = ar.dict(Some(value))?;
        return Ok(entries.into_iter().map(|(_, v)| v).collect());
    }
    if fields.get("NS.objects").is_some() {
        return ar.array(Some(value));
    }
    Ok(fields.own().map(|(_, v)| v).collect())
}

/// Whether `value` is a list or dictionary with something in it, or an object with such a one.
fn holds_a_list(ar: &Archive<'_>, value: Value<'_>) -> Result<bool, QlabError> {
    let filled = |value| -> Result<bool, QlabError> {
        Ok(!ar.array(Some(value))?.is_empty() || !ar.dict(Some(value))?.is_empty())
    };
    if filled(value)? {
        return Ok(true);
    }
    for member in members(ar, value)? {
        if filled(member)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The cue `key` names, else the list or cart.
fn named(
    cues: &HashMap<String, CueId>,
    lists: &HashMap<String, CueListId>,
    key: &str,
) -> Option<CueId> {
    let list = || lists.get(key).map(|l| l.as_target());
    cues.get(key).copied().or_else(list)
}

/// The QLab network patch type that sends OSC messages.
const OSC_DEVICE: &str = "com.figure53.oscmessage";

/// A QLab level matrix (`AudioLevelMatrix`): each cell's linear level and its trim.
struct Matrix {
    cells: HashMap<(u32, u32), (f64, f64)>,
    gangs: HashMap<String, Vec<(u32, u32)>>,
}

impl Matrix {
    /// Reads the cells up to row `rows` and column `columns`; the rest are left out.
    fn read(
        ar: &Archive<'_>,
        value: Option<Value<'_>>,
        rows: u32,
        columns: u32,
    ) -> Result<Self, QlabError> {
        let mut matrix = Self {
            cells: HashMap::new(),
            gangs: HashMap::new(),
        };
        let Some(fields) = ar.fields(value.unwrap_or(Value::Null))? else {
            return Ok(matrix);
        };
        for (_, entry) in ar.dict(fields.get("entries"))? {
            let Some(e) = ar.fields(entry)? else {
                continue;
            };
            let (Some(row), Some(col)) = (
                cell_index(ar.number(e.get("row"))?),
                cell_index(ar.number(e.get("column"))?),
            ) else {
                continue;
            };
            if row > rows || col > columns {
                continue;
            }
            let level = ar.number(e.get("initialLevel"))?.unwrap_or(0.0).max(0.0);
            let trim = ar.number(e.get("trimLevel"))?.unwrap_or(1.0).max(0.0);
            matrix.cells.insert((row, col), (level, trim));
            if let Some(gang) = ar.string(e.get("gang"))?.filter(|g| !g.is_empty()) {
                matrix.gangs.entry(gang).or_default().push((row, col));
            }
        }
        for cells in matrix.gangs.values_mut() {
            cells.sort_unstable();
        }
        Ok(matrix)
    }

    /// The linear gain at a cell, its trim applied; 0 (silent) where QLab stores none.
    fn gain(&self, row: u32, col: u32) -> f64 {
        self.cells
            .get(&(row, col))
            .map_or(0.0, |(level, trim)| level * trim)
    }

    fn db(&self, row: u32, col: u32) -> f64 {
        gain_db(self.gain(row, col))
    }

    /// The level at a cell without its trim, in dB; silent where QLab stores none.
    fn level_db(&self, row: u32, col: u32) -> f64 {
        gain_db(self.cells.get(&(row, col)).map_or(0.0, |(level, _)| *level))
    }

    /// The trim at a cell in dB; 0 dB where QLab stores none.
    fn trim_db(&self, row: u32, col: u32) -> f64 {
        self.cells
            .get(&(row, col))
            .map_or(0.0, |(_, trim)| gain_db(*trim))
    }

    /// Whether a sounding cell has a trim other than unity.
    fn trimmed_at(&self, row: u32, col: u32) -> bool {
        self.cells
            .get(&(row, col))
            .is_some_and(|(level, trim)| *trim != 1.0 && *level > 0.0)
    }

    fn stored(&self, row: u32, col: u32) -> bool {
        self.cells.contains_key(&(row, col))
    }
}

/// One cell of a patch-aimed Fade's matrix (row 0 column 0 the master; row i column 0 cue output
/// i's level; row 0 column j device output j's; row i column j the crosspoint from cue output i
/// to device output j), as a patch's own `levels` are laid out (manual pp. 429-430).
fn patch_fade_cell(levels: &mut PatchFadeLevels, row: Option<u32>, col: Option<u32>, db: f64) {
    let set = |list: &mut Vec<Option<f64>>, at: u32| {
        let at = at as usize;
        if list.len() <= at {
            list.resize(at + 1, None);
        }
        if let Some(slot) = list.get_mut(at) {
            *slot = Some(db);
        }
    };
    match (row, col) {
        (Some(0), Some(0)) => levels.master_db = Some(db),
        (Some(r), Some(0)) if (1..=MAX_CUE_OUTPUTS).contains(&r) => {
            set(&mut levels.output_db, r - 1)
        }
        (Some(0), Some(c)) if (1..=MAX_DEVICE_OUTPUTS).contains(&c) => {
            set(&mut levels.device_output_db, c - 1);
        }
        (Some(r), Some(c))
            if (1..=MAX_CUE_OUTPUTS).contains(&r) && (1..=MAX_DEVICE_OUTPUTS).contains(&c) =>
        {
            levels.crosspoints.push(PatchCrosspoint {
                output: r - 1,
                device_output: c - 1,
                db,
            });
        }
        _ => {}
    }
}

fn cell_index(n: Option<f64>) -> Option<u32> {
    n.filter(|n| (0.0..=1_000_000.0).contains(n) && n.fract() == 0.0)
        .map(|n| n as u32)
}

/// A linear gain in dB, to a thousandth (QLab stores 32-bit values); silence at or below
/// [`SILENCE_DB`].
fn gain_db(gain: f64) -> f64 {
    if !gain.is_finite() || gain <= 0.0 {
        return SILENCE_DB;
    }
    let db = (20.0 * gain.log10() * 1000.0).round() / 1000.0;
    db.clamp(SILENCE_DB, MAX_DB)
}

/// A time to the microsecond (QLab stores 32-bit values), 0 to [`MAX_TIME`].
fn time(t: Option<f64>) -> f64 {
    t.map_or(0.0, round_time).clamp(0.0, MAX_TIME)
}

fn round_time(t: f64) -> f64 {
    if t.is_finite() {
        (t * 1_000_000.0).round() / 1_000_000.0
    } else {
        0.0
    }
}

fn no_fade() -> FadeSpec {
    FadeSpec {
        duration: 0.0,
        curve: FadeCurve::Linear,
    }
}

/// An integer field.
/// A cart tile written as two whole numbers from 1, row then column, with anything else
/// between and around them ("{2, 3}", "2,3"); `None` for any other text.
fn tile_words(text: &str) -> Option<CartPosition> {
    let mut numbers = text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<u16>().ok().filter(|n| *n >= 1));
    let (Some(Some(row)), Some(Some(column)), None) =
        (numbers.next(), numbers.next(), numbers.next())
    else {
        return None;
    };
    Some(CartPosition { row, column })
}

fn num(ar: &Archive<'_>, f: &Fields<'_>, key: &str) -> Result<Option<i64>, QlabError> {
    Ok(ar
        .number(f.get(key))?
        .filter(|n| n.fract() == 0.0 && n.abs() < 1e15)
        .map(|n| n as i64))
}

/// The action of a QLab key map entry, in words: "The shortcut for {} ...". A name not listed
/// is split into lower-case words.
fn key_action(name: &str) -> String {
    let words = match name {
        "go" => "GO",
        "pauseAll" => "pausing all cues",
        "resumeAll" => "resuming all cues",
        "loadSelected" => "loading the selected cue",
        "pauseResumeSelected" => "pausing or resuming the selected cue",
        "preview" => "previewing the selected cue",
        "panicSelected" => "panicking the selected cue",
        "editNumber" => "editing the cue number",
        "editName" => "editing the cue name",
        "editNotes" => "editing the cue notes",
        "editTarget" => "editing the cue target",
        "editPreWait" => "editing the pre-wait",
        "editAction" => "editing the duration",
        "editPostWait" => "editing the post-wait",
        "cycleContinue" => "cycling the continue mode",
        "flag" => "flagging the cue",
        "cycleTargetType" => "cycling the target type",
        other => {
            let mut out = String::with_capacity(other.len() + 8);
            for c in other.chars() {
                if c.is_uppercase() && !out.is_empty() {
                    out.push(' ');
                }
                out.extend(c.to_lowercase());
            }
            return out;
        }
    };
    words.to_owned()
}

/// A shape as the file holds it: its points with the two ends.
struct RawShape {
    kind: CurveType,
    parameter: f64,
    points: Vec<(f64, f64)>,
}

/// The shape `key` (`upShape` or `downShape`) in `shapes`: type 0 custom, 1 S-curve,
/// 2 parametric, 3 linear; `curveParameter`; and `shapeEntries`, points `t` (the time) and `v`
/// (the height in the graph), both 0 to 1, whose first and last are its ends. `Some(None)`:
/// there is none. `None`: another type, too many points or one that cannot be read.
fn raw_shape(
    ar: &Archive<'_>,
    shapes: &Fields<'_>,
    key: &str,
) -> Result<Option<Option<RawShape>>, QlabError> {
    let Some(s) = ar.fields(shapes.get(key).unwrap_or(Value::Null))? else {
        return Ok(Some(None));
    };
    let kind = match num(ar, &s, "type")? {
        None | Some(1) => CurveType::SCurve,
        Some(0) => CurveType::Custom,
        Some(2) => CurveType::Parametric,
        Some(3) => CurveType::Linear,
        Some(_) => return Ok(None),
    };
    let parameter = ar
        .number(s.get("curveParameter"))?
        .unwrap_or(DEFAULT_CURVE_PARAMETER);
    let entries = ar.array(s.get("shapeEntries"))?;
    if entries.len() > MAX_CURVE_POINTS + 2 {
        return Ok(None);
    }
    let mut points = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(e) = ar.fields(entry)? else {
            return Ok(None);
        };
        let (Some(t), Some(v)) = (ar.number(e.get("t"))?, ar.number(e.get("v"))?) else {
            return Ok(None);
        };
        points.push((t, v));
    }
    Ok(Some(Some(RawShape {
        kind,
        parameter,
        points,
    })))
}

/// One of a Fade's shapes, without the ends, which are fixed and openLab does not store. `None`
/// for a shape openLab cannot hold: another type, a parameter or point out of range, points out
/// of order or too many.
fn shape(
    ar: &Archive<'_>,
    shapes: &Fields<'_>,
    key: &str,
) -> Result<Option<CurveShape>, QlabError> {
    let Some(raw) = raw_shape(ar, shapes, key)? else {
        return Ok(None);
    };
    let Some(raw) = raw else {
        return Ok(Some(CurveShape::default()));
    };
    let shape = CurveShape {
        kind: raw.kind,
        parameter: raw.parameter,
        points: (raw.points.into_iter())
            .filter(|&(t, _)| t != 0.0 && t != 1.0)
            .map(|(t, v)| CurvePoint { t, v })
            .collect(),
    };
    Ok(shape.is_valid().then_some(shape))
}

/// A slice's plays: `infiniteLoop` loops until devamped, else `playCount` (0 skips it, -1 is
/// QLab's own number for looping without end).
fn plays(ar: &Archive<'_>, f: &Fields<'_>) -> Result<PlayCount, QlabError> {
    if ar.boolean(f.get("infiniteLoop"))?.unwrap_or(false) {
        return Ok(PlayCount::Endless);
    }
    Ok(match num(ar, f, "playCount")? {
        Some(-1) => PlayCount::Endless,
        Some(0) => PlayCount::Skip,
        Some(n) if n > 0 => PlayCount::from_stored(u32::try_from(n).unwrap_or(u32::MAX)),
        _ => PlayCount::ONCE,
    })
}

/// QLab's colour names to openLab's; none for one openLab does not know.
fn colour(name: Option<&str>) -> CueColor {
    name.and_then(CueColor::from_shared_name)
        .unwrap_or(CueColor::None)
}

/// The openLab hotkey for QLab's key character and modifiers (shift, control, option,
/// command); `None` for no key or one openLab cannot name.
fn hotkey(character: Option<f64>, mods: [Option<bool>; 4]) -> Option<Hotkey> {
    let c = character.filter(|c| *c > 0.0 && c.fract() == 0.0)? as u32;
    let key = match c {
        32 => "space".to_owned(),
        13 | 3 => "return".to_owned(),
        9 => "tab".to_owned(),
        27 => "escape".to_owned(),
        0xF700 => "up".to_owned(),
        0xF701 => "down".to_owned(),
        0xF702 => "left".to_owned(),
        0xF703 => "right".to_owned(),
        0xF704..=0xF70F => format!("f{}", c - 0xF704 + 1),
        _ => {
            let ch = char::from_u32(c)
                .filter(|ch| !ch.is_control() && !('\u{F700}'..='\u{F8FF}').contains(ch))?;
            ch.to_lowercase().collect()
        }
    };
    let [shift, control, alt, command] = mods.map(|m| m.unwrap_or(false));
    Some(Hotkey {
        key,
        modifiers: Modifiers {
            shift,
            control,
            alt,
            command,
        },
    })
}

/// "{w, h}" as whole pixels, each at least 1.
fn size(text: &Option<String>) -> Option<(u32, u32)> {
    let inner = text
        .as_deref()?
        .trim()
        .strip_prefix('{')?
        .strip_suffix('}')?;
    let (w, h) = inner.split_once(',')?;
    let side = |s: &str| -> Option<u32> {
        let v: f64 = s.trim().parse().ok()?;
        (v.is_finite() && v >= 1.0).then(|| v.min(1_000_000.0) as u32)
    };
    Some((side(w)?, side(h)?))
}

/// An OSC message as QLab's text field holds it: the address, then arguments separated by
/// spaces, a quoted string kept whole; a whole number is an int, a number with a point a float,
/// anything else a string.
fn parse_osc(text: &str) -> (String, Vec<OscArg>) {
    let mut tokens = Vec::new();
    let mut chars = text.trim().chars().peekable();
    while chars.peek().is_some() {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else {
            break;
        };
        let mut token = String::new();
        if first == '"' {
            chars.next();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => {
                        if let Some(n) = chars.next() {
                            token.push(n);
                        }
                    }
                    c => token.push(c),
                }
            }
            tokens.push((token, true));
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                token.push(c);
            }
            tokens.push((token, false));
        }
    }
    let mut tokens = tokens.into_iter();
    let address = tokens.next().map(|(t, _)| t).unwrap_or_default();
    let args = tokens
        .map(|(t, quoted)| {
            if !quoted {
                if let Ok(i) = t.parse::<i32>() {
                    return OscArg::Int { value: i };
                }
                if let Ok(f) = t.parse::<f32>()
                    && f.is_finite()
                    && t.contains('.')
                {
                    return OscArg::Float { value: f };
                }
            }
            OscArg::String { value: t }
        })
        .collect();
    (address, args)
}

/// QLab's class in our words, for the report and a placeholder's name (a group is a cart only
/// when that is why it is one). A class not listed loses its `Cue` suffix and is split into
/// words.
fn type_words(class: &str, reason: QlabUnsupportedReason) -> String {
    let words = match class {
        "MIDIFileCue" => "MIDI File",
        "MIDICue" => "MIDI",
        "TitlesCue" | "TextCue" => "Text",
        "OSCCue" | "NetworkCue" => "Network",
        "GroupCue" if reason == QlabUnsupportedReason::Cart => "Cart",
        "GroupCue" => "Group",
        other => {
            let stem = other.strip_suffix("Cue").unwrap_or(other);
            if stem.is_empty() {
                return "unknown".into();
            }
            let mut out = String::with_capacity(stem.len() + 4);
            let mut prev_lower = false;
            for c in stem.chars() {
                if c.is_uppercase() && prev_lower {
                    out.push(' ');
                }
                prev_lower = c.is_lowercase();
                out.push(c);
            }
            return out;
        }
    };
    words.to_owned()
}

/// A unique id as read, within [`MAX_ID_BYTES`].
fn cut_id(id: Option<String>) -> String {
    cut_bytes(&id.unwrap_or_default(), MAX_ID_BYTES)
}

/// A new cue with a QLab cue's common fields and openLab's defaults for the rest (a Memo).
fn base_cue(id: CueId, common: &Common) -> Cue {
    Cue {
        id,
        number: (!common.number.is_empty()).then(|| common.number.clone()),
        name: common.name.clone(),
        notes: common.notes.clone(),
        notes_runs: Vec::new(),
        color: CueColor::None,
        second_color: CueColor::None,
        flagged: false,
        armed: true,
        auto_load: false,
        skip_if_disarmed: false,
        pre_wait: common.pre_wait,
        post_wait: common.post_wait,
        continue_mode: common.continue_mode,
        triggers: Triggers {
            hotkey: None,
            hotkey_enabled: false,
            wall_clock: WallClockTrigger::default(),
            midi: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: FadeAndStopOthers::default(),
        duck_others: DuckOthers::default(),
        cart_position: None,
        kind: CueKind::Memo,
    }
}

/// A name within openLab's name limit (characters).
fn cut_name(name: &str) -> String {
    name.chars().take(MAX_NAME_SCALARS).collect()
}

/// `text` cut to at most `max` bytes on a character boundary.
fn cut_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_text_splits_into_typed_arguments() {
        let (address, args) = parse_osc("/cue/1/level 0 -6.5 \"a b\" word");
        assert_eq!(address, "/cue/1/level");
        assert_eq!(
            args,
            vec![
                OscArg::Int { value: 0 },
                OscArg::Float { value: -6.5 },
                OscArg::String {
                    value: "a b".into()
                },
                OscArg::String {
                    value: "word".into()
                },
            ]
        );
    }

    #[test]
    fn qlab_keys_name_as_the_app_does() {
        let none = [None; 4];
        assert_eq!(hotkey(Some(97.0), none).map(|k| k.key), Some("a".into()));
        assert_eq!(
            hotkey(Some(32.0), none).map(|k| k.key),
            Some("space".into())
        );
        assert_eq!(
            hotkey(Some(63240.0), none).map(|k| k.key),
            Some("f5".into())
        );
        assert_eq!(hotkey(Some(0.0), none), None);
    }

    #[test]
    fn effects_past_those_a_note_names_are_counted_and_not_held() {
        let mut found = FoundEffects::default();
        for _ in 0..1000 {
            found.hold(&[Value::Int(1); 1000]);
        }
        assert_eq!(found.entries.len(), MAX_EFFECTS_NAMED);
        assert_eq!(found.more, 1_000_000 - MAX_EFFECTS_NAMED);
    }
}
