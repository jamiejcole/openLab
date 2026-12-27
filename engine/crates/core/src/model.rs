// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace-level model: ids, workspace, cue lists, patches, settings.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::cue::{
    Cue, DEFAULT_OUTPUT_MAX_DB, DEFAULT_OUTPUT_MIN_DB, Hotkey, LevelLimits, Modifiers,
};
use crate::effects::OutputChain;
use crate::network_text::NetworkMessageType;
use crate::osc_access::OscAccess;

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        // The order of the bytes, as derived, but of one number and not byte by byte: every map of
        // thousands of cues is searched by it.
        impl Ord for $name {
            #[inline]
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                self.0.as_u128().cmp(&other.0.as_u128())
            }
        }

        impl PartialOrd for $name {
            #[inline]
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

id_type!(
    /// Stable workspace id; names the recovery and backup files.
    WorkspaceId
);
id_type!(
    /// Stable cue id, independent of the cue number (CUE-08). Targets refer to it.
    CueId
);
id_type!(
    /// Stable cue list id.
    CueListId
);
id_type!(
    /// Stable output patch id.
    PatchId
);
id_type!(
    /// Stable network patch id.
    NetworkPatchId
);
id_type!(
    /// Stable MIDI output patch id.
    MidiPatchId
);
id_type!(
    /// Stable audio input patch id.
    InputPatchId
);
id_type!(
    /// An effect's id, its own within its chain (`effects.rs`). A Fade cue names its target's
    /// effects by it.
    EffectId
);
id_type!(
    /// Stable video stage id.
    StageId
);
id_type!(
    /// Stable video output route id.
    RouteId
);
id_type!(
    /// Stable id of a stage's region, unique in the workspace.
    RegionId
);

/// A complete show document (WS-01).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    pub settings: WorkspaceSettings,
    pub patches: Vec<OutputPatch>,
    pub network_patches: Vec<NetworkPatch>,
    /// MIDI output patches (CT-31; QLab 5 manual p. 114), in the settings page's order. Absent
    /// from a file that has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midi_patches: Vec<crate::midi::MidiPatch>,
    /// Audio input patches (CT-02; QLab 5 manual p. 105), in the settings page's order. Absent
    /// from a file that has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_patches: Vec<crate::mic::InputPatch>,
    /// Video output routes (VID-01): where stages' regions go. Absent from a file that has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<crate::video::OutputRoute>,
    /// Video stages (VID-01). Absent from a file that has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<crate::video::Stage>,
    /// The workspace was in Show Mode when saved (SM-01): it reopens in Show Mode. Only the saved
    /// copy carries it: the engine keeps the live mode beside the model (not undoable, and a
    /// change does not mark the workspace unsaved) and writes it into each copy it saves, and
    /// takes it back out when a file is opened, so a workspace on the wire or in the model is
    /// always `false`. Absent from the file means Edit Mode; a value that is not a boolean reads
    /// as Edit Mode (`load_show` warns).
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "bool_or_false"
    )]
    pub show_mode: bool,
    /// Last so the readable parts of the file come first.
    pub cue_lists: Vec<CueList>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// `true` for a `true`, `false` for anything else: a damaged `show_mode` must not refuse the
/// show. Read as raw text, not as a `Value`, which would refuse a number out of range or
/// nesting past the parser's limit (the same value under an unknown key loads fine).
fn bool_or_false<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let raw = Option::<Box<serde_json::value::RawValue>>::deserialize(deserializer)?;
    Ok(raw.is_some_and(|r| r.get() == "true"))
}

impl Workspace {
    /// The name of a new workspace.
    pub const UNTITLED: &str = "Untitled";

    /// A new, empty workspace (WS-02): one empty cue list, one stereo patch and one network patch
    /// that sends OSC to this computer over UDP (QLab 5 manual p. 111: a new workspace starts with
    /// a network patch set up to send to itself), the defaults of docs/file-format.md section 4.
    /// The ids come from the caller because core draws no randomness. Only new workspaces get
    /// the network patch; a loaded file keeps the patches it has.
    pub fn new_empty(
        id: WorkspaceId,
        list: CueListId,
        patch: PatchId,
        network: NetworkPatchId,
    ) -> Self {
        let output = PatchOutput {
            name: String::new(),
            level_db: 0.0,
            mute: false,
            polarity_inverted: false,
            chain: Default::default(),
        };
        Self {
            id,
            name: Self::UNTITLED.to_owned(),
            settings: WorkspaceSettings {
                min_go_interval: 0.0,
                panic_duration: 1.0,
                osc_access: OscAccess::default(),
                output_max_db: DEFAULT_OUTPUT_MAX_DB,
                output_min_db: DEFAULT_OUTPUT_MIN_DB,
                hotkeys: TransportHotkeys::default(),
                osc_controls: crate::OscControls::default(),
                auto_number_increment: 1.0,
                new_cues_auto_load: false,
                auto_number_new_cues: true,
                lock_playhead: true,
                go_needs_key_up: false,
                autosave: true,
                backup_automatically: true,
                backup_before_saving: true,
                rotate_backups: true,
                osc_port: DEFAULT_OSC_PORT,
                osc_text_port: DEFAULT_OSC_TEXT_PORT,
                active_cues_newest_top: false,
                osc_enabled: true,
                copy_media_on_add: true,
                log_osc_in: false,
                log_osc_out: false,
                cue_list_row_size: RowSize::Medium,
                cart_tile_size: RowSize::Medium,
                toolbox_order: Vec::new(),
                open_cue: None,
                open_cue_on: false,
                close_cue: None,
                close_cue_on: false,
                cue_templates: Default::default(),
                midi_controls: crate::midi::MidiControls::default(),
                log_midi_in: false,
                log_midi_out: false,
                audition: crate::AuditionOutputs::default(),
            },
            patches: vec![OutputPatch {
                id: patch,
                name: "Patch 1".to_owned(),
                master_db: 0.0,
                outputs: vec![output; 2],
                crosspoints: Vec::new(),
                device_outputs: Vec::new(),
            }],
            network_patches: vec![NetworkPatch {
                id: network,
                name: "Network 1".to_owned(),
                host: "127.0.0.1".to_owned(),
                port: 53000,
                protocol: NetworkProtocol::Udp,
                interface: None,
                message: Default::default(),
            }],
            midi_patches: Vec::new(),
            input_patches: Vec::new(),
            routes: Vec::new(),
            stages: Vec::new(),
            show_mode: false,
            cue_lists: vec![CueList {
                id: list,
                name: "Main Cue List".to_owned(),
                number: None,
                cues: Vec::new(),
                timecode: Default::default(),
                cart: None,
                settings: Default::default(),
            }],
        }
    }

    /// The list GO and the playhead controls act on when no other has been chosen: the first that
    /// is not a cart, since a cart has no playhead. `None` only for a workspace of carts alone,
    /// which load and import repair never leave.
    pub fn main_list(&self) -> Option<CueListId> {
        self.cue_lists.iter().find(|l| !l.is_cart()).map(|l| l.id)
    }

    /// Whether `list` is a cue list here with a playhead (there, and not a cart).
    pub fn has_playhead(&self, list: CueListId) -> bool {
        self.cue_lists.iter().any(|l| l.id == list && !l.is_cart())
    }

    /// Finds a cue by id in any list, at any group depth.
    pub fn find_cue(&self, id: CueId) -> Option<&Cue> {
        self.cues().find(|cue| cue.id == id)
    }

    /// What the target id `id` names: a cue, else the cue list or cart whose id it is (QLab 5 manual
    /// p. 134: a cue may target a cue list), else nothing. The one place that says so.
    pub fn target(&self, id: CueId) -> Option<Target<'_>> {
        Target::named(id, |id| self.find_cue(id), &self.cue_lists)
    }

    /// What a typed target number names: the first cue with it, else the list or cart with it.
    pub fn target_numbered(&self, number: &str) -> Option<Target<'_>> {
        let cue = self.cues().find(|c| c.number.as_deref() == Some(number));
        let list = || (self.cue_lists.iter()).find(|l| l.number.as_deref() == Some(number));
        cue.map(Target::Cue).or_else(|| list().map(Target::List))
    }

    /// [`Workspace::find_cue`], for changing the cue.
    pub fn find_cue_mut(&mut self, id: CueId) -> Option<&mut Cue> {
        let path = crate::tree::find_path(self, id)?;
        crate::tree::cue_at_mut(self, &path)
    }

    /// Every cue of every list, lists in order, each list depth-first
    /// ([`crate::descendants`]).
    pub fn cues(&self) -> impl Iterator<Item = &Cue> {
        self.cue_lists
            .iter()
            .flat_map(|list| crate::tree::descendants(&list.cues))
    }

    /// Every cue whose enabled hotkey is `hotkey` (same key and modifiers; a cue whose hotkey
    /// trigger is switched off keeps its key but is not started by it), in workspace order (lists in
    /// order, cues depth-first). A press starts all of them: as in QLab 5, cues may share a
    /// hotkey and that is not a problem (QLab check K1). None when a workspace transport
    /// key is `hotkey`: the workspace action wins and no cue is started by that key (QLab check
    /// K1b; validation warns `HotkeyUsedByWorkspace`). Iterative, so nesting depth cannot
    /// overflow the stack.
    pub fn cues_with_hotkey(&self, hotkey: &Hotkey) -> Vec<CueId> {
        let mut out = Vec::new();
        if self.settings.hotkeys.action_of(hotkey).is_some() {
            return out;
        }
        out.extend(
            self.cues()
                .filter(|cue| cue.triggers.active_hotkey() == Some(hotkey))
                .map(|cue| cue.id),
        );
        out
    }
}

/// What a cue's target is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target<'w> {
    Cue(&'w Cue),
    /// A cue list or cart.
    List(&'w CueList),
}

impl<'w> Target<'w> {
    /// What `id` names, `cue_of` finding a cue: the cue, else the list or cart.
    pub(crate) fn named(
        id: CueId,
        cue_of: impl FnOnce(CueId) -> Option<&'w Cue>,
        lists: &'w [CueList],
    ) -> Option<Self> {
        let list = || lists.iter().find(|l| l.id.as_target() == id);
        cue_of(id).map(Self::Cue).or_else(|| list().map(Self::List))
    }

    /// The id a cue's target holds for it.
    pub fn id(self) -> CueId {
        match self {
            Self::Cue(cue) => cue.id,
            Self::List(list) => list.id.as_target(),
        }
    }

    pub fn number(self) -> Option<&'w str> {
        match self {
            Self::Cue(cue) => cue.number.as_deref(),
            Self::List(list) => list.number.as_deref(),
        }
    }

    /// The cue; `None` for a list or cart.
    pub fn cue(self) -> Option<&'w Cue> {
        match self {
            Self::Cue(cue) => Some(cue),
            Self::List(_) => None,
        }
    }

    /// Whether a Fade of it is one of the cues inside it: relative, and of their sound alone (a
    /// list is faded as a Group is).
    pub fn holds_cues(self) -> bool {
        match self {
            Self::Cue(cue) => matches!(cue.kind, crate::cue::CueKind::Group { .. }),
            Self::List(_) => true,
        }
    }
}

impl CueListId {
    /// The list as a cue's target holds it: targets are ids of cues, and one may be a list's.
    pub fn as_target(self) -> CueId {
        CueId(self.0)
    }
}

/// A cue list with its own playhead (CL-01), or a cart (CL-04), which has none.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueList {
    pub id: CueListId,
    pub name: String,
    /// The list's number, as a cue has one (QLab 5 shows it on a cue list's Basics tab). Free text, at
    /// most one list holds a given number; absent or `null`: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    pub cues: Vec<Cue>,
    /// Following incoming timecode (TRG-04). Left out when it is a new list's; absent: that.
    #[serde(default, skip_serializing_if = "crate::TimecodeSync::is_default")]
    pub timecode: crate::TimecodeSync,
    /// A cart's grid (CL-04): the list is a cart, its cues on tiles with no playhead. Absent: a
    /// cue list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cart: Option<crate::cart::CartGrid>,
    /// Its colour, flag, notes, armed state, auto-load and triggers. Left out when they are a new
    /// list's; absent: those.
    #[serde(default, skip_serializing_if = "crate::ListSettings::is_default")]
    pub settings: Box<crate::ListSettings>,
}

impl CueList {
    /// Whether the list is a cart.
    pub fn is_cart(&self) -> bool {
        self.cart.is_some()
    }
}

/// A named set of logical outputs (AUD-07). Mapping to device channels is per machine (WS-07),
/// not stored here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputPatch {
    pub id: PatchId,
    pub name: String,
    /// Patch master level (PB-11).
    pub master_db: f64,
    /// One entry per output; the patch's channel count is its length, 1 to
    /// [`MAX_CUE_OUTPUTS`].
    ///
    /// [`MAX_CUE_OUTPUTS`]: crate::MAX_CUE_OUTPUTS
    pub outputs: Vec<PatchOutput>,
    /// The crosspoints set in the patch editor's routing matrix, sorted by cue output then
    /// device output, each pair at most once. A cue output with no crosspoint listed for a device
    /// output goes to the device output this machine maps it to (WS-07) at 0 dB, and to no
    /// other; a listed one sets that pair's level ([`SILENCE_DB`]: not routed), so a patch with
    /// none plays as its mapping says. Device outputs are 0-based device channels, below
    /// [`MAX_DEVICE_OUTPUTS`]; ones the device lacks are kept and not heard.
    ///
    /// [`SILENCE_DB`]: crate::SILENCE_DB
    /// [`MAX_DEVICE_OUTPUTS`]: crate::MAX_DEVICE_OUTPUTS
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crosspoints: Vec<PatchCrosspoint>,
    /// Level, mute and solo of device outputs, sorted by device output, each at most once. A device
    /// output not listed is at 0 dB, unmuted, not soloed. Applies to everything the patch sends there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub device_outputs: Vec<DeviceOutputLevel>,
}

impl OutputPatch {
    /// Puts the master and every output level within `limits`.
    pub fn limit_levels(&mut self, limits: LevelLimits) {
        self.master_db = limits.limit(self.master_db);
        for output in &mut self.outputs {
            output.level_db = limits.limit(output.level_db);
        }
        for crosspoint in &mut self.crosspoints {
            crosspoint.db = limits.limit(crosspoint.db);
        }
        for device_output in &mut self.device_outputs {
            device_output.level_db = limits.limit(device_output.level_db);
        }
    }

    /// The level listed for cue output `output` to device output `device_output`, if any.
    pub fn crosspoint(&self, output: u32, device_output: u32) -> Option<f64> {
        self.crosspoints
            .binary_search_by_key(&(output, device_output), PatchCrosspoint::key)
            .ok()
            .and_then(|i| self.crosspoints.get(i))
            .map(|c| c.db)
    }

    /// The level, mute and solo of device output `device_output` (0 dB, unmuted, not soloed when
    /// not listed).
    pub fn device_output(&self, device_output: u32) -> DeviceOutputLevel {
        self.device_outputs
            .binary_search_by_key(&device_output, |d| d.device_output)
            .ok()
            .and_then(|i| self.device_outputs.get(i))
            .cloned()
            .unwrap_or(DeviceOutputLevel {
                device_output,
                level_db: 0.0,
                mute: false,
                solo: false,
                chain: OutputChain::default(),
            })
    }
}

/// One crosspoint of a patch's routing matrix: cue output `output` to device output
/// `device_output` (both 0-based) at `db`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PatchCrosspoint {
    pub output: u32,
    pub device_output: u32,
    pub db: f64,
}

impl PatchCrosspoint {
    /// What the list is sorted by.
    pub fn key(&self) -> (u32, u32) {
        (self.output, self.device_output)
    }
}

/// The level, mute and solo of one device output of a patch (0-based). Muting keeps `level_db`.
/// While any device output of the patch is soloed, the patch's unsoloed device outputs are silent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceOutputLevel {
    pub device_output: u32,
    pub level_db: f64,
    pub mute: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub solo: bool,
    /// Its effects, after everything the patch sends there.
    #[serde(flatten)]
    pub chain: OutputChain,
}

impl DeviceOutputLevel {
    /// 0 dB, unmuted, not soloed and without effects: what a device output not listed has.
    pub fn is_default(&self) -> bool {
        self.level_db == 0.0 && !self.mute && !self.solo && self.chain.is_default()
    }
}

/// One output of a patch (a cue output). Muting keeps `level_db`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PatchOutput {
    /// What a cue's Levels tab shows under this output's fader; empty shows its number.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub level_db: f64,
    pub mute: bool,
    pub polarity_inverted: bool,
    /// Its effects, shared by every cue that plays through it.
    #[serde(flatten)]
    pub chain: OutputChain,
}

/// A destination for Network cues.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NetworkPatch {
    pub id: NetworkPatchId,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub protocol: NetworkProtocol,
    /// The network interface the destination is sent from (a system name such as `en0`);
    /// none lets the system route it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// What its cues send. Absent in a file: OSC.
    #[serde(default, skip_serializing_if = "NetworkMessageType::is_osc")]
    pub message: NetworkMessageType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkProtocol {
    Udp,
    Tcp,
}

/// The longest a panic fades, in seconds.
pub const MAX_PANIC_DURATION: f64 = 60.0;

/// Settings that travel with the show file (WS-06). Times in seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSettings {
    /// Double-GO protection: GOs closer together than this are ignored (PB-02). 0 to 10 s; 0 = off.
    pub min_go_interval: f64,
    /// Panic fade-out time (PB-03), 0 to [`MAX_PANIC_DURATION`].
    pub panic_duration: f64,
    /// Who may do what over OSC (NET-02): the passcode table with each passcode's rights.
    pub osc_access: OscAccess,
    /// Highest level any fader in the workspace may hold, -30 to +12 dB (PB-11).
    pub output_max_db: f64,
    /// Levels at or below this are silent (-inf), -180 to -40 dB (PB-11).
    pub output_min_db: f64,
    pub hotkeys: TransportHotkeys,
    /// Each workspace action's custom OSC address (QLab 5, Workspace Settings, Controls, OSC;
    /// manual pp. 102-104). Absent in a file: none.
    #[serde(default)]
    pub osc_controls: crate::OscControls,
    /// Step between auto-numbered cues; greater than 0.
    pub auto_number_increment: f64,
    /// Cues made from now on have `auto_load` set (QLab 5, Workspace Settings, General; manual
    /// p. 128). Cues already in the workspace are not changed. Absent in a file: off.
    #[serde(default)]
    pub new_cues_auto_load: bool,
    /// Whether a cue made with `AddCue { auto_number }` gets the next number (QLab 5, Workspace
    /// Settings, General; manual p. 100). Absent in a file: on. Paste and OSC never number.
    #[serde(default = "default_true")]
    pub auto_number_new_cues: bool,
    /// Whether the app keeps the selection and the playhead together (manual p. 100). Absent in
    /// a file: on. The engine only stores it; the app acts on it.
    #[serde(default = "default_true")]
    pub lock_playhead: bool,
    /// Whether the app accepts another GO from the GO key only after the key was released
    /// (manual p. 100). Absent in a file: off. The engine only stores it; the app acts on it.
    #[serde(default)]
    pub go_needs_key_up: bool,
    /// Whether this workspace is autosaved (QLab 5, Workspace Settings, General; manual pp.
    /// 99-102). The interval is the app's, not the workspace's. Absent in a file: on.
    #[serde(default = "default_true")]
    pub autosave: bool,
    /// Whether each autosave of a saved workspace also leaves a timestamped copy in its backups
    /// folder (manual p. 100). Absent in a file: on.
    #[serde(default = "default_true")]
    pub backup_automatically: bool,
    /// Whether a save first copies the file it replaces into the backups folder (manual p. 100).
    /// Absent in a file: on.
    #[serde(default = "default_true")]
    pub backup_before_saving: bool,
    /// Whether making a backup also thins the folder: the newest 20 of the last hour, then one
    /// per hour for a day, then one per day (manual pp. 100-101). Off deletes nothing. Absent in
    /// a file: on.
    #[serde(default = "default_true")]
    pub rotate_backups: bool,
    /// The port this workspace listens on for OSC, UDP and TCP (QLab 5, Network; manual pp.
    /// 111-113). 53000 is the app-wide port every workspace answers on, so only another value
    /// opens a listener of its own. Absent in a file: 53000.
    #[serde(default = "default_osc_port")]
    pub osc_port: u16,
    /// The UDP port this workspace takes plain text lines on, each read as the OSC message it
    /// spells (QLab 5, Network; manual pp. 111-113, 382). 53535 is the app-wide plain-text port
    /// every workspace answers on, so only another value opens a socket of its own. Never the
    /// same as `osc_port`. Absent in a file: 53535.
    #[serde(default = "default_osc_text_port")]
    pub osc_text_port: u16,
    /// Whether the Active Cues tab lists the newest cue at the top (QLab 5, Workspace Settings,
    /// General, Display; manual p. 102). Absent in a file: off (newest at the bottom). The
    /// engine only stores it; the app acts on it.
    #[serde(default)]
    pub active_cues_newest_top: bool,
    /// Whether OSC may reach this workspace at all (QLab 5, Network, OSC Access; manual p. 112).
    /// Off: every OSC message to it is refused with `denied`, whoever the peer, and peers
    /// connected before lose their rights. Absent in a file: on.
    #[serde(default = "default_true")]
    pub osc_enabled: bool,
    /// Whether a file set as a cue's target is copied into the show folder (`audio` or
    /// `video`) and the cue pointed at the copy (QLab 5, Workspace Settings, General, File
    /// Management; manual p. 100). Absent in a file: on. The engine does the copying.
    #[serde(default = "default_true")]
    pub copy_media_on_add: bool,
    /// Whether the show log records each OSC message the engine receives (QLab 5, Workspace
    /// Status, Logs, OSC input; manual p. 165: saved with the workspace since 5.5). Absent in a
    /// file: off. While any open workspace has it on, every message is recorded.
    #[serde(default)]
    pub log_osc_in: bool,
    /// Whether the show log records each message this workspace's Network cues send (QLab 5,
    /// Logs, OSC output). Absent in a file: off.
    #[serde(default)]
    pub log_osc_out: bool,
    /// How large the app draws a cue list's rows (QLab 5, Workspace Settings, General, Display;
    /// manual p. 102). Absent in a file: medium. The engine only stores it; the app acts on it.
    #[serde(default)]
    pub cue_list_row_size: RowSize,
    /// How large the app draws a cart's tiles at the least (QLab 5, Workspace Settings, General,
    /// Display; manual p. 137). Absent in a file: medium. The engine only stores it.
    #[serde(default)]
    pub cart_tile_size: RowSize,
    /// The order of the app's Toolbox rows (QLab 5 manual p. 98): cue type names (`audio`,
    /// `go_to`, ...). Empty: the default order. A type missing from the list follows the listed
    /// ones in the default order, so a cue type added later still has a row. The engine only
    /// stores it (names it does not know are the app's to ignore); the app draws and acts on it.
    #[serde(default)]
    pub toolbox_order: Vec<String>,
    /// The cue named in the open-cue row (QLab 5, Workspace Settings, General; manual p. 100);
    /// `None`: none. Kept while the row is unticked, as QLab keeps the number beside an empty box.
    /// Stored by id so renumbering keeps the link. A cue deleted since leaves its id here (an undo
    /// of the delete restores it): the app says so, and a load clears it with a warning. The
    /// engine only stores it; the app acts on it.
    #[serde(default)]
    pub open_cue: Option<CueId>,
    /// Whether the open-cue row is ticked: the app starts `open_cue` when it opens the workspace.
    /// Never on without a cue.
    #[serde(default)]
    pub open_cue_on: bool,
    /// The cue named in the close-cue row; as `open_cue` otherwise.
    #[serde(default)]
    pub close_cue: Option<CueId>,
    /// Whether the close-cue row is ticked: the app offers `close_cue` before it closes the
    /// workspace. Never on without a cue.
    #[serde(default)]
    pub close_cue_on: bool,
    /// Cue templates (CUE-10; QLab 5, Workspace Settings, Templates, manual p. 105): by cue type
    /// (a key of [`CUE_TYPES`](crate::cue::CUE_TYPES)), the cue a new cue of that type starts as.
    /// A type with no entry starts as the app's built-in default. A template holds no number, no
    /// hotkey and no children; its id is its own and never in the cue tree. Absent in a file: none.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub cue_templates: std::collections::BTreeMap<String, Cue>,
    /// The workspace's MIDI controls (QLab 5, Workspace Settings, Controls, MIDI; manual pp.
    /// 354-355): its listening channel, the voice messages that run its actions and MIDI Show
    /// Control. Absent in a file: off.
    #[serde(default, skip_serializing_if = "crate::midi::MidiControls::is_off")]
    pub midi_controls: crate::midi::MidiControls,
    /// Whether the show log records each MIDI message received (QLab 5, Logs, MIDI input).
    /// Absent in a file: off.
    #[serde(default)]
    pub log_midi_in: bool,
    /// Whether the show log records each message this workspace's MIDI cues send (QLab 5,
    /// Logs, MIDI output). Absent in a file: off.
    #[serde(default)]
    pub log_midi_out: bool,
    /// Where auditioned cues go (PB-09; QLab 5, Workspace Settings, Audition). A patch or stage it
    /// names is in the workspace. Absent in a file: [`AuditionOutputs`](crate::AuditionOutputs)'
    /// defaults.
    #[serde(default, skip_serializing_if = "crate::AuditionOutputs::is_default")]
    pub audition: crate::AuditionOutputs,
}

/// The display size of a cue list's rows or a cart's tiles: small shows the most cues, large
/// reads best at a distance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowSize {
    Small,
    #[default]
    Medium,
    Large,
}

fn default_true() -> bool {
    true
}

/// The app-wide OSC port, which a workspace without a port of its own answers on.
pub const DEFAULT_OSC_PORT: u16 = 53000;

fn default_osc_port() -> u16 {
    DEFAULT_OSC_PORT
}

/// The app-wide plain-text port, which a workspace without one of its own answers on.
pub const DEFAULT_OSC_TEXT_PORT: u16 = 53535;

fn default_osc_text_port() -> u16 {
    DEFAULT_OSC_TEXT_PORT
}

impl WorkspaceSettings {
    /// The volume limits every level in the workspace lives in.
    pub fn limits(&self) -> LevelLimits {
        LevelLimits {
            max_db: self.output_max_db,
            min_db: self.output_min_db,
        }
    }
}

/// Remappable workspace keys (TRG-01, TRG-07): the transport keys, the selected-cue keys and the
/// cue-editing keys of QLab 5's keyboard map (Workspace Settings, Controls, Keyboard). `None` = no key. Esc is not among them:
/// Panic All is the fixed panic key, as in QLab. Neither is a Next / Previous Cue key (format v6
/// dropped them): QLab's key map has none and takes no Up or Down arrow, which move the
/// selection (and with it the playhead).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransportHotkeys {
    pub go: Option<Hotkey>,
    pub pause_all: Option<Hotkey>,
    pub resume_all: Option<Hotkey>,
    /// Load the selected cue (QLab: Load Last Selected, `L`).
    pub load_selected: Option<Hotkey>,
    /// Pause or resume the selected cues (QLab: `P`).
    pub pause_resume_selected: Option<Hotkey>,
    /// Preview the selected cue (QLab: Preview, `V`).
    pub preview_selected: Option<Hotkey>,
    /// Panic the selected cue (QLab: Panic Selected, `S`). Panic All (Esc) stays outside the map.
    pub panic_selected: Option<Hotkey>,
    /// The cue-editing keys (TRG-07): each acts on the cues selected in the app's cue list and
    /// does nothing in the engine, which only keeps the key from a cue's hotkey. Edit the
    /// selected cue's number (QLab: `N`).
    pub edit_number: Option<Hotkey>,
    /// Edit its name (`Q`).
    pub edit_name: Option<Hotkey>,
    /// Edit its notes (`O`).
    pub edit_notes: Option<Hotkey>,
    /// Edit its target (`T`).
    pub edit_target: Option<Hotkey>,
    /// Edit its pre-wait (`E`).
    pub edit_pre_wait: Option<Hotkey>,
    /// Edit its duration (`D`).
    pub edit_duration: Option<Hotkey>,
    /// Edit its post-wait (`W`).
    pub edit_post_wait: Option<Hotkey>,
    /// Step its continue mode (`C`).
    pub cycle_continue: Option<Hotkey>,
    /// Flag or unflag it (`F`).
    pub toggle_flag: Option<Hotkey>,
    /// Step a Fade or Reset cue between a cue and a patch target (Option-T). A file without it
    /// (one saved before it existed) gets Option-T.
    #[serde(default = "cycle_target_type_key")]
    pub cycle_target_type: Option<Hotkey>,
    /// Audition GO (PB-09; QLab: Option-Space). A file without it gets that key, unless a cue or
    /// another key of its map has it (`load_show`).
    #[serde(default = "audition_go_key")]
    pub audition_go: Option<Hotkey>,
    /// Audition Preview of the selected cue (QLab: Option-V); a file without it as `audition_go`.
    #[serde(default = "audition_preview_key")]
    pub audition_preview: Option<Hotkey>,
}

fn option_key(key: &str) -> Option<Hotkey> {
    Some(Hotkey {
        key: key.into(),
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    })
}

/// Option-Space, the default Audition GO key.
fn audition_go_key() -> Option<Hotkey> {
    option_key("space")
}

/// Option-V, the default Audition Preview key.
fn audition_preview_key() -> Option<Hotkey> {
    option_key("v")
}

/// Option-T, the default key that steps a Fade or Reset cue's target type.
fn cycle_target_type_key() -> Option<Hotkey> {
    Some(Hotkey {
        key: "t".into(),
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    })
}

impl TransportHotkeys {
    /// Every key with its field name (`"go"`, `"pause_all"`, ...), in declaration order.
    pub fn slots(&self) -> [(&'static str, &Option<Hotkey>); 19] {
        [
            ("go", &self.go),
            ("pause_all", &self.pause_all),
            ("resume_all", &self.resume_all),
            ("load_selected", &self.load_selected),
            ("pause_resume_selected", &self.pause_resume_selected),
            ("preview_selected", &self.preview_selected),
            ("panic_selected", &self.panic_selected),
            ("edit_number", &self.edit_number),
            ("edit_name", &self.edit_name),
            ("edit_notes", &self.edit_notes),
            ("edit_target", &self.edit_target),
            ("edit_pre_wait", &self.edit_pre_wait),
            ("edit_duration", &self.edit_duration),
            ("edit_post_wait", &self.edit_post_wait),
            ("cycle_continue", &self.cycle_continue),
            ("toggle_flag", &self.toggle_flag),
            ("cycle_target_type", &self.cycle_target_type),
            ("audition_go", &self.audition_go),
            ("audition_preview", &self.audition_preview),
        ]
    }

    /// The workspace action whose key is `hotkey` (same key and modifiers), by its field name
    /// (`"go"`, `"load_selected"`, ...), or `None`.
    pub fn action_of(&self, hotkey: &Hotkey) -> Option<&'static str> {
        self.slots()
            .into_iter()
            .find_map(|(name, key)| (key.as_ref() == Some(hotkey)).then_some(name))
    }
}

/// The show-file path of the key named `name` by [`TransportHotkeys::slots`], for warnings and
/// refusals.
pub(crate) fn hotkey_field(name: &str) -> &'static str {
    match name {
        "go" => "settings.hotkeys.go",
        "pause_all" => "settings.hotkeys.pause_all",
        "resume_all" => "settings.hotkeys.resume_all",
        "load_selected" => "settings.hotkeys.load_selected",
        "pause_resume_selected" => "settings.hotkeys.pause_resume_selected",
        "preview_selected" => "settings.hotkeys.preview_selected",
        "panic_selected" => "settings.hotkeys.panic_selected",
        "edit_number" => "settings.hotkeys.edit_number",
        "edit_name" => "settings.hotkeys.edit_name",
        "edit_notes" => "settings.hotkeys.edit_notes",
        "edit_target" => "settings.hotkeys.edit_target",
        "edit_pre_wait" => "settings.hotkeys.edit_pre_wait",
        "edit_duration" => "settings.hotkeys.edit_duration",
        "edit_post_wait" => "settings.hotkeys.edit_post_wait",
        "cycle_continue" => "settings.hotkeys.cycle_continue",
        "toggle_flag" => "settings.hotkeys.toggle_flag",
        "cycle_target_type" => "settings.hotkeys.cycle_target_type",
        "audition_go" => "settings.hotkeys.audition_go",
        "audition_preview" => "settings.hotkeys.audition_preview",
        _ => "settings.hotkeys",
    }
}

/// Keys no workspace key may be: Esc and Up / Down, each with any modifiers (QLab 5 refuses Esc
/// as the fixed panic key and the arrows whatever is held).
pub fn is_reserved_key(hotkey: &Hotkey) -> bool {
    hotkey.key == "escape" || matches!(hotkey.key.as_str(), "up" | "down")
}

impl Default for TransportHotkeys {
    /// A new workspace's keys, QLab 5's defaults.
    fn default() -> Self {
        let key = |key: &str| {
            Some(Hotkey {
                key: key.into(),
                modifiers: Modifiers::default(),
            })
        };
        Self {
            go: key("space"),
            pause_all: key("["),
            resume_all: key("]"),
            load_selected: key("l"),
            pause_resume_selected: key("p"),
            preview_selected: key("v"),
            panic_selected: key("s"),
            edit_number: key("n"),
            edit_name: key("q"),
            edit_notes: key("o"),
            edit_target: key("t"),
            edit_pre_wait: key("e"),
            edit_duration: key("d"),
            edit_post_wait: key("w"),
            cycle_continue: key("c"),
            toggle_flag: key("f"),
            cycle_target_type: cycle_target_type_key(),
            audition_go: audition_go_key(),
            audition_preview: audition_preview_key(),
        }
    }
}
