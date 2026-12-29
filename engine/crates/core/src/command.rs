// SPDX-License-Identifier: GPL-3.0-or-later

//! Editing commands (ED-03, ED-04, ED-05, ED-07, ED-08). Every mutation of the cue tree is a
//! [`Command`]; applying one returns its [`Inverse`], which is itself a command.
//!
//! Rules every command follows:
//! - A refused command leaves the workspace exactly as it was.
//! - A command never introduces an [`Error`](crate::Severity::Error) or a value problem that
//!   [`repair`](crate::repair) would have to fix (NFR-03): duplicate ids or numbers, nesting
//!   beyond [`MAX_GROUP_DEPTH`], non-finite or out-of-range times and levels. So `save_show`
//!   accepts the result.
//! - References are not checked: a target, patch or destination that does not exist, a wrong
//!   kind of target and trigger cycles are the broken-cue state, which
//!   [`validate`](crate::validate) reports as warnings. Removing a cue leaves such references
//!   behind, and undo has to be able to put back states that contain them. UI code picks targets
//!   from existing cues; [`prepare_paste`] drops references a pasted cue cannot keep.
//! - Applying the inverse of a command restores the workspace exactly, ids and order included.

mod cart;
mod effects;
mod lists;
mod numbers;
mod properties;
mod structure;
pub(crate) mod templates;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::cart::{CartGrid, CartPosition};
use crate::command_model::{
    HotkeyClash, NetworkPatchProperty, OscRightsTarget, PatchProperty, WorkspaceSetting,
    apply_model, no_change,
};
use crate::cue::{
    ContinueMode, Cue, CueColor, CueKind, DuckOthers, FadeAndStopOthers, GroupMode, MediaRef,
    OscArg, PlaylistCrossfade, SecondTrigger, Triggers,
};
use crate::effects::{Effects, Medium};
use crate::model::{
    CueId, CueListId, EffectId, NetworkPatch, NetworkPatchId, OutputPatch, PatchId, RegionId,
    RouteId, StageId, Workspace,
};
use crate::network::MessageIssue;
use crate::osc_access::OscRights;
use crate::picture::BlendMode;
use crate::tree::{find_path, find_paths, height, walk_mut};
use crate::validate::{IssueKind, MAX_GROUP_DEPTH, ValidationIssue, visit};
use crate::video::{OutputRoute, Region, RegionProperty, RouteProperty, Stage, StageProperty};
pub use effects::EffectEdit;
pub(crate) use effects::edited as edited_effects;
pub use numbers::next_auto_number;
pub use properties::{PARTIAL_KIND_FIELDS, omitted_kind_field};

pub(crate) use lists::{list_settings_commands, set_list_property};
use numbers::{next_number_between, renumber, set_numbers};
pub(crate) use properties::blank_cue;
use properties::{batch_set, set_property, set_property_at};
use structure::{Run, Taken, insert, position_of, relocate, remove};
use templates::{set_template, set_template_property};

/// What undoes a command. Applying it gives the command that redoes the original.
pub type Inverse = Command;

/// Where a cue goes: inside the cue list `list`, directly (no `parent`) or inside the group
/// `parent`, as the child at `index`. `index` counts the cues already there, after the moved
/// cue has been taken out when it is being moved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub list: CueListId,
    pub parent: Option<CueId>,
    pub index: usize,
}

/// One editable property of a cue. Each variant is the whole new value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CueProperty {
    Name {
        value: String,
    },
    /// The notes and their styled parts together; leaving `runs` out makes them plain.
    Notes {
        value: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        runs: Vec<crate::TextRun>,
    },
    Color {
        value: CueColor,
    },
    /// The colour shown once the cue has been started; `none` turns the second colour off.
    SecondColor {
        value: CueColor,
    },
    Flagged {
        value: bool,
    },
    Armed {
        value: bool,
    },
    AutoLoad {
        value: bool,
    },
    SkipIfDisarmed {
        value: bool,
    },
    PreWait {
        value: f64,
    },
    /// A Wait cue's post-wait is its duration: on a Wait cue this sets the duration.
    PostWait {
        value: f64,
    },
    ContinueMode {
        value: ContinueMode,
    },
    Triggers {
        value: Triggers,
    },
    /// Any cue. `play_next`/`play_previous` act only on Playlist groups; elsewhere they are kept
    /// but act as `nothing`, and validation warns (a group mode change can make them apply).
    SecondTrigger {
        value: SecondTrigger,
    },
    SecondTriggerOnRelease {
        value: bool,
    },
    /// Its "fade and stop others" settings. The duration is finite, 0 to `MAX_TIME`.
    FadeAndStopOthers {
        value: FadeAndStopOthers,
    },
    /// Its "duck or boost others" settings: dB from -120 to +12, time 0 to `MAX_TIME`.
    DuckOthers {
        value: DuckOthers,
    },
    /// Only for kinds that have a target.
    Target {
        value: Option<CueId>,
    },
    /// Only for Groups. Children are not touched.
    GroupMode {
        value: GroupMode,
    },
    /// Only for Groups, whatever their mode: how a playlist blends its children.
    Crossfade {
        value: PlaylistCrossfade,
    },
    /// Replaces everything kind-specific: levels, routing, fades, slices, network arguments.
    /// Neither the old nor the new kind may be a Group: add and remove cues for that.
    Kind {
        value: CueKind,
    },
    /// The named top-level fields of the cue's kind (`levels`, `curve`, `slices`, ...) with these
    /// values, every other field as the engine has it now, so an edit from another client to a
    /// field not named here is kept. Same rules as `Kind` (never a Group; the result is judged
    /// as a whole new kind is); `type`, `children` and `media` cannot be named (`media` has its
    /// own property, which stores the path), nor a field the kind does not have. The inverse is
    /// the whole old `Kind`.
    KindFields {
        value: serde_json::Map<String, serde_json::Value>,
    },
    /// Only for Audio and Video cues: the file alone, so a replaced file leaves levels, routing,
    /// fades, slices and the stage as they are. `None` clears it. The engine stores a path inside the show folder
    /// relative to it ([`Command::prepare`]).
    Media {
        value: Option<MediaRef>,
    },
    /// Only for Video and Text cues: the stage it is drawn on; `None` is "none". A stage that is not in
    /// the workspace is accepted, as a missing patch is: the cue shows broken (`stage_missing`).
    Stage {
        value: Option<StageId>,
    },
    /// Only for Audio, Mic, Video and Fade cues: every effect, in order (AUD-16). Ids need only
    /// differ within the list, so several cues may be given the same one.
    Effects {
        /// Which of the cue's lists (a Text cue has only the picture's). Left out: the sound's.
        #[serde(default, skip_serializing_if = "Medium::is_sound")]
        list: Medium,
        value: Effects,
    },
    /// One change to the cue's effects as the engine has them now. Judged as the whole new list
    /// is; the inverse is an [`Self::Effects`].
    EditEffects {
        /// Which of the cue's lists. Left out: the sound's.
        #[serde(default, skip_serializing_if = "Medium::is_sound")]
        list: Medium,
        edit: EffectEdit,
    },
    /// Only for Video and Text cues: how the picture blends with what is below it (VID-10).
    BlendMode {
        value: BlendMode,
    },
    /// Only for Network cues. A new value must name an existing network patch.
    Destination {
        value: NetworkPatchId,
    },
    /// Only for Network cues. An OSC address pattern (`network::check_message`).
    Address {
        value: String,
    },
    /// Only for Network cues. At most `MAX_OSC_ARGS` arguments within the message size limits.
    Args {
        value: Vec<OscArg>,
    },
    /// For Wait, Fade, Network, MIDI, Timecode and Mic cues: how long the action lasts, in
    /// seconds (CUE-02, CT-20, CT-10, CT-02). Finite, from 0 to `MAX_TIME`; a Mic cue's 0 runs
    /// until it is stopped. A running Wait or Fade takes the new duration from its start.
    Duration {
        value: f64,
    },
    /// Only for Load cues: the time it loads its target to, in seconds (CT-14). Finite, from
    /// `-MAX_TIME` to `MAX_TIME` (negative: that long before the target's end); read when the
    /// Load cue's action starts.
    LoadToTime {
        value: f64,
    },
}

/// A cue's number. `None` clears it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumberAssignment {
    pub id: CueId,
    pub number: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "one command per edit, never on the audio path; boxing the cue would only move it"
)]
pub enum Command {
    /// Adds one cue, with its children if it is a Group. With `auto_number` and the workspace's
    /// auto-numbering on, its number is replaced by [`next_auto_number`] (ED-08), which may be none;
    /// with it off the cue keeps the number it came with.
    AddCue {
        at: Position,
        cue: Cue,
        #[serde(default)]
        auto_number: bool,
    },
    /// Adds several cues, in order, as one step. Ids must be fresh: see [`prepare_paste`].
    Paste {
        at: Position,
        cues: Vec<Cue>,
    },
    /// Adds the cues of a clipboard copied anywhere, in order, as one step (ED-05). The engine
    /// turns it into a [`Command::Paste`] with [`prepare_paste`] and fresh ids before applying
    /// it ([`Command::prepare`]); core's `apply` refuses it with [`CommandError::NotPrepared`].
    PasteClipboard {
        at: Position,
        cues: Vec<Cue>,
        /// The folder of the show the cues were copied from, absolute, as the client knows it;
        /// absent for a show never saved. The cues' relative media paths are read against it, so
        /// the files still play when pasted into a show in another folder (ED-05, WS-03).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_dir: Option<String>,
    },
    /// Removes a cue and its children.
    RemoveCue {
        id: CueId,
    },
    /// Moves a cue to `index` among the cues it is already beside.
    MoveCue {
        id: CueId,
        index: usize,
    },
    /// Moves a cue, with its children, to another group or cue list (ED-03).
    ReparentCue {
        id: CueId,
        to: Position,
    },
    SetCueProperty {
        id: CueId,
        property: CueProperty,
    },
    /// Sets one property on several cues (ED-04); all or none. Not for `Kind`.
    BatchSet {
        ids: Vec<CueId>,
        property: CueProperty,
    },
    /// Sets or clears several numbers at once. The numbers after the change must be unique,
    /// so cues may swap numbers.
    SetCueNumbers {
        numbers: Vec<NumberAssignment>,
    },
    /// Numbers `ids` `start`, `start + increment`, … in cue list order, whatever order `ids` is
    /// in (ED-08), each with `prefix` before and `suffix` after, skipping any number a cue
    /// outside `ids` already has. A group is numbered before its children, if both are listed.
    Renumber {
        ids: Vec<CueId>,
        start: f64,
        increment: f64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        prefix: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        suffix: String,
    },
    /// Several commands as one undo step. If one is refused, none is applied. May not contain
    /// another transaction.
    Transaction {
        commands: Vec<Command>,
    },
    /// One workspace setting (ED-07; PB-02, PB-03, PB-11, NET-02, NFR-05, ED-08, TRG-01).
    SetWorkspaceSetting {
        setting: WorkspaceSetting,
    },
    /// Adds an output patch at `index` (0 to the current count).
    AddPatch {
        index: usize,
        patch: OutputPatch,
    },
    /// Removes an output patch. Refused while a cue routes to it, unless `even_if_used`
    /// (the inverse of an add sets it: undo must restore exactly).
    RemovePatch {
        id: PatchId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        even_if_used: bool,
    },
    /// Moves a patch to `index` among the patches (counted after taking it out).
    MovePatch {
        id: PatchId,
        index: usize,
    },
    SetPatchProperty {
        id: PatchId,
        property: PatchProperty,
    },
    AddNetworkPatch {
        index: usize,
        patch: NetworkPatch,
    },
    /// As [`Command::RemovePatch`], for the cues' network destinations.
    RemoveNetworkPatch {
        id: NetworkPatchId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        even_if_used: bool,
    },
    MoveNetworkPatch {
        id: NetworkPatchId,
        index: usize,
    },
    SetNetworkPatchProperty {
        id: NetworkPatchId,
        property: NetworkPatchProperty,
    },
    /// Adds a MIDI output patch at `index` (at most `MAX_MIDI_PATCHES`).
    AddMidiPatch {
        index: usize,
        patch: crate::midi::MidiPatch,
    },
    /// As [`Command::RemovePatch`], for the MIDI cues' patches.
    RemoveMidiPatch {
        id: crate::model::MidiPatchId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        even_if_used: bool,
    },
    MoveMidiPatch {
        id: crate::model::MidiPatchId,
        index: usize,
    },
    SetMidiPatchProperty {
        id: crate::model::MidiPatchId,
        property: crate::command_model::MidiPatchProperty,
    },
    /// Adds an audio input patch at `index` (at most `MAX_INPUT_PATCHES`; CT-02).
    AddInputPatch {
        index: usize,
        patch: crate::mic::InputPatch,
    },
    /// As [`Command::RemovePatch`], for the Mic cues' input patches.
    RemoveInputPatch {
        id: crate::model::InputPatchId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        even_if_used: bool,
    },
    MoveInputPatch {
        id: crate::model::InputPatchId,
        index: usize,
    },
    SetInputPatchProperty {
        id: crate::model::InputPatchId,
        property: crate::command_model::InputPatchProperty,
    },
    /// Adds a stage at `index` (0 to the current count; at most `MAX_STAGES`).
    AddStage {
        index: usize,
        stage: Stage,
    },
    /// Removes a stage. Its per-machine display choice stays in the machine settings, so an
    /// undo brings the stage back on its display.
    RemoveStage {
        id: StageId,
    },
    /// Moves a stage to `index` among the stages (counted after taking it out).
    MoveStage {
        id: StageId,
        index: usize,
    },
    SetStageProperty {
        id: StageId,
        property: StageProperty,
    },
    /// Adds an output route at `index` (0 to the current count; at most `MAX_ROUTES`). The
    /// regions named in `regions` (each must exist and have no route) are sent to it: the undo of
    /// a route's removal puts its regions back on it.
    AddRoute {
        index: usize,
        route: OutputRoute,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        regions: Vec<RegionId>,
    },
    /// Removes an output route. Regions sent to it are left with none; the inverse puts them
    /// back. Its per-machine display choice stays in the machine settings, so an undo brings it
    /// back on its display.
    RemoveRoute {
        id: RouteId,
    },
    /// Moves a route to `index` among the routes (counted after taking it out).
    MoveRoute {
        id: RouteId,
        index: usize,
    },
    SetRouteProperty {
        id: RouteId,
        property: RouteProperty,
    },
    /// Adds a region to `stage` at `index` (0 to its count; at most `MAX_REGIONS`), inside the
    /// stage, its route one the workspace has (or none).
    AddRegion {
        stage: StageId,
        index: usize,
        region: Region,
    },
    RemoveRegion {
        stage: StageId,
        id: RegionId,
    },
    SetRegionProperty {
        stage: StageId,
        id: RegionId,
        property: RegionProperty,
    },
    /// Adds an empty cue list at `index` (0 to the current count).
    AddCueList {
        index: usize,
        id: CueListId,
        name: String,
    },
    /// Removes a cue list with its cues (the inverse restores both). Refused if it is the only
    /// list.
    RemoveCueList {
        id: CueListId,
    },
    MoveCueList {
        id: CueListId,
        index: usize,
    },
    RenameCueList {
        id: CueListId,
        name: String,
    },
    /// Sets or clears (`None`) a cue list's number. Free text of a name's limits (non-empty, at most
    /// 1024 characters, no control character); refused if another list has it.
    SetCueListNumber {
        id: CueListId,
        number: Option<String>,
    },
    /// Sets a cue list's timecode settings, whole (TRG-04). A value load would put right (a
    /// channel, freewheel or lookback time out of range, a MIDI device name that cannot be
    /// stored) is refused. Undoable; two of one list coalesce.
    SetCueListTimecode {
        id: CueListId,
        timecode: crate::TimecodeSync,
    },
    /// Sets one of a cue list's or cart's own settings (CL-01, CL-04): its notes, colour, flag,
    /// armed state, auto-load, triggers and the options beside them, each a `CueProperty` judged
    /// as on a cue. Any other property is refused. Undoable; two of one list and property
    /// coalesce.
    SetCueListProperty {
        id: CueListId,
        property: CueProperty,
    },
    /// Adds an empty cart (CL-04) at `index` among the lists (0 to the current count): a cue list
    /// whose cues sit on the tiles of a `grid`, rows and columns 1 to 15, and are started
    /// directly, with no playhead. Its inverse is a [`Command::RemoveCueList`].
    AddCart {
        index: usize,
        id: CueListId,
        name: String,
        #[serde(default)]
        grid: CartGrid,
    },
    /// Sets a cart's grid, rows and columns 1 to 15. Refused when a cue's tile would be off it
    /// (QLab 5 manual p. 137): its cues are moved or deleted first.
    SetCartGrid {
        id: CueListId,
        grid: CartGrid,
    },
    /// Puts a cue of a cart on an empty tile of its grid; a tile another cue holds is refused.
    MoveCartCue {
        id: CueId,
        to: CartPosition,
    },
    /// Swaps the tiles of two cues of one cart.
    SwapCartCues {
        a: CueId,
        b: CueId,
    },
    /// Sets the template of one cue type (CUE-10) to `template`, or back to the app's built-in
    /// default (`None`). `kind` is a cue type name (`audio`, `go_to`, ...); the template is a cue of
    /// that type with no number, no hotkey and, for a Group, no children, judged as a cue of the
    /// type is. Cues already made are not changed. Its inverse is this command with the old one.
    SetCueTemplate {
        kind: String,
        #[serde(default)]
        template: Option<Box<Cue>>,
    },
    /// One property of the template of `kind`, which must be set already: the edit
    /// `SetCueProperty` makes of a cue, judged as it is. Its inverse is a `SetCueTemplate`.
    SetCueTemplateProperty {
        kind: String,
        property: CueProperty,
    },
    /// Renames the workspace: the show title (`name` of the settings upsert), not the file.
    RenameWorkspace {
        name: String,
    },
    /// Adds a row to the OSC passcode table at `index` (0 to the current count; NET-02). The
    /// passcode is 1 to 32 digits, not already in the table; Edit and Control need View; the
    /// table holds at most 16.
    AddOscPasscode {
        index: usize,
        passcode: String,
        rights: OscRights,
    },
    /// Removes a row. Any passcode may go, the last included: with no row and No Passcode
    /// without rights nobody can connect, which the user can undo.
    RemoveOscPasscode {
        passcode: String,
    },
    /// Sets the rights of a row, or of the No Passcode row. Edit and Control need View.
    SetOscRights {
        target: OscRightsTarget,
        rights: OscRights,
    },
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CommandError {
    #[error("cue {0} does not exist")]
    CueNotFound(CueId),
    #[error("cue list {0} does not exist")]
    CueListNotFound(CueListId),
    #[error("cue {parent} is not in cue list {list}")]
    ParentNotInList { parent: CueId, list: CueListId },
    #[error("cue {0} is not a group")]
    NotAGroup(CueId),
    #[error("position {index} is past the {len} cues there")]
    IndexOutOfRange { index: usize, len: usize },
    #[error("cue id {0} is already in use")]
    DuplicateCueId(CueId),
    #[error("cues cannot be nested deeper than {MAX_GROUP_DEPTH} levels")]
    NestingTooDeep,
    #[error("cue {0} cannot be moved into itself")]
    MoveIntoSelf(CueId),
    #[error("number \"{number}\" is already used by cue {used_by}")]
    DuplicateNumber { number: String, used_by: CueId },
    #[error("cue {0}: a number cannot be empty; clear it instead")]
    EmptyNumber(CueId),
    #[error("cue {0} appears twice in one number assignment")]
    DuplicateAssignment(CueId),
    #[error("invalid auto-numbering: {0}")]
    InvalidNumbering(&'static str),
    #[error("cue {0} does not have that property")]
    PropertyNotApplicable(CueId),
    #[error("a cue's kind cannot be replaced by or with a Group (cue {0})")]
    KindChangeInvolvesGroup(CueId),
    #[error("that property cannot be set on several cues at once")]
    NotBatchable,
    #[error("cue values are invalid: {}", join(.0))]
    InvalidCue(Vec<ValidationIssue>),
    #[error("patch {0} does not exist")]
    PatchNotFound(PatchId),
    #[error("network patch {0} does not exist")]
    NetworkPatchNotFound(NetworkPatchId),
    #[error("stage {0} does not exist")]
    StageNotFound(StageId),
    #[error("stage id {0} is already in use")]
    DuplicateStageId(StageId),
    #[error("output route {0} does not exist")]
    RouteNotFound(RouteId),
    #[error("output route id {0} is already in use")]
    DuplicateRouteId(RouteId),
    #[error("region {0} does not exist")]
    RegionNotFound(RegionId),
    #[error("region id {0} is already in use")]
    DuplicateRegionId(RegionId),
    #[error("patch id {0} is already in use")]
    DuplicatePatchId(PatchId),
    #[error("network patch id {0} is already in use")]
    DuplicateNetworkPatchId(NetworkPatchId),
    #[error("MIDI patch {0} does not exist")]
    MidiPatchNotFound(crate::model::MidiPatchId),
    #[error("MIDI patch id {0} is already in use")]
    DuplicateMidiPatchId(crate::model::MidiPatchId),
    #[error("MIDI patch {patch} is used by cue {cue}")]
    MidiPatchInUse {
        patch: crate::model::MidiPatchId,
        cue: CueId,
    },
    #[error("input patch {0} does not exist")]
    InputPatchNotFound(crate::model::InputPatchId),
    #[error("input patch id {0} is already in use")]
    DuplicateInputPatchId(crate::model::InputPatchId),
    #[error("input patch {patch} is used by cue {cue}")]
    InputPatchInUse {
        patch: crate::model::InputPatchId,
        cue: CueId,
    },
    #[error("cue list id {0} is already in use")]
    DuplicateCueListId(CueListId),
    #[error("patch {patch} is used by cue {cue}")]
    PatchInUse { patch: PatchId, cue: CueId },
    #[error("network patch {patch} is used by cue {cue}")]
    NetworkPatchInUse { patch: NetworkPatchId, cue: CueId },
    /// A stage a cue is playing on (or is loaded, pre-waiting or stopping on) cannot be
    /// removed: the engine refuses it, naming both as the operator sees them.
    #[error("stage \"{stage}\" cannot be removed while cue \"{cue}\" uses it")]
    StageInUse { stage: String, cue: String },
    #[error("cue list {0} is the last list that is not a cart")]
    LastCueList(CueListId),
    #[error("cue list {0} is not a cart")]
    NotACart(CueListId),
    #[error("cue {0} is not on a cart's tile")]
    NotInCart(CueId),
    #[error("that tile of the cart holds cue {0}")]
    CartTileTaken(CueId),
    #[error("cart {0} has no free tile")]
    CartFull(CueListId),
    /// `label` names the cue as the operator sees it (its number and name), never by its id.
    #[error("the cart's grid would leave {label} off it. Move or delete that cue first.")]
    CartTooSmall { cue: CueId, label: String },
    #[error("a cart cannot hold a Group cue (cue {0})")]
    GroupInCart(CueId),
    #[error("a cue in a cart does not continue (cue {0})")]
    ContinueInCart(CueId),
    #[error("effect {0} does not exist")]
    EffectNotFound(EffectId),
    #[error("patch {patch} has no output {output}")]
    PatchOutputOutOfRange { patch: PatchId, output: usize },
    #[error("{0}")]
    InvalidValue(&'static str),
    /// A workspace key edit broke a key-map rule (TRG-01); `field` is the key's show-file path.
    #[error("{field}: {reason}")]
    HotkeyRefused {
        field: &'static str,
        reason: HotkeyClash,
    },
    /// A custom OSC address edit broke a rule ([`crate::check_osc_control`]); the reason in
    /// words names the action that has the address already.
    #[error("{reason}")]
    OscAddressRefused { reason: crate::OscAddressProblem },
    #[error("the Network cue's message is invalid: {0}")]
    InvalidMessage(MessageIssue),
    #[error("values are invalid: {}", join(.0))]
    InvalidModel(Vec<ValidationIssue>),
    #[error("transactions cannot be nested")]
    NestedTransaction,
    /// The workspace would be too large for a snapshot of it to reach the app
    /// ([`crate::MAX_WORKSPACE_WEIGHT`]).
    #[error(
        "the workspace would be too large to send to the app (its weight would pass {limit} bytes); \
         remove cues or shorten notes first"
    )]
    WorkspaceTooLarge { limit: usize },
    #[error("command {index} of the transaction was refused: {source}")]
    InTransaction {
        index: usize,
        source: Box<CommandError>,
    },
    /// Command `index` of a transaction was refused and undoing the commands before it failed
    /// too (`rollback`), which only a wrong inverse can cause. Unlike every other error the
    /// workspace is partly changed (still valid: each command is atomic); [`History`] drops its
    /// steps, which no longer fit it.
    ///
    /// [`History`]: crate::History
    #[error(
        "command {index} of the transaction was refused ({source}) and undoing the commands \
         before it failed ({rollback}); the workspace is partly changed"
    )]
    RollbackFailed {
        index: usize,
        source: Box<CommandError>,
        rollback: Box<CommandError>,
    },
    /// An undo or redo that may not be done as the show is by now; it is done with.
    #[error("the show has changed since, so the {what} was not done: {why}")]
    StepRefused { what: &'static str, why: String },
    /// A `PasteClipboard` reached `apply` without [`Command::prepare`]: a bug in the caller.
    #[error("the pasted cues were not prepared")]
    NotPrepared,
    /// The cue tree was not as expected. Nothing was changed.
    #[error("internal inconsistency in the cue tree; command refused")]
    Internal,
}

/// A refused edit's issues, worded as refusals: nothing was repaired or kept.
fn join(issues: &[ValidationIssue]) -> String {
    issues
        .iter()
        .map(|issue| issue.as_refusal().to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

impl Workspace {
    /// Where the cue `id` is.
    pub fn position(&self, id: CueId) -> Option<Position> {
        position_of(self, &find_path(self, id)?)
    }

    /// Applies `command`. On success returns the command that undoes it; on failure the
    /// workspace is exactly as it was.
    pub fn apply(&mut self, command: Command) -> Result<Inverse, CommandError> {
        match command {
            Command::Transaction { commands } => transaction(self, commands, false),
            other => single(self, other, false),
        }
    }

    /// Applies an undo or redo step. It puts back a state the workspace had, so it is not
    /// refused for a value problem that state already had when the show was loaded (a hotkey
    /// name load only warns about): an undo must never get stuck on one. For [`History`] only:
    /// it skips value checks, so it must never be given a command from a client.
    ///
    /// [`History`]: crate::History
    pub(crate) fn apply_restoring(&mut self, command: Command) -> Result<Inverse, CommandError> {
        match command {
            Command::Transaction { commands } => transaction(self, commands, true),
            other => single(self, other, true),
        }
    }
}

/// Applies `commands` in order as one step. If one is refused, the steps already applied are
/// undone with their own inverses, newest first: every inverse restores exactly what its command
/// changed, so this costs what the transaction touched, not the size of the show. That the
/// inverses restore exactly is held by tests (`tests/transaction_rollback.rs`), not checked here:
/// a copy of the workspace per transaction would cost the size of the show, and a check only
/// debug builds made would make them act differently.
fn transaction(
    ws: &mut Workspace,
    commands: Vec<Command>,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    #[cfg(feature = "fault-injection")]
    let (commands, rollback_fails) = fault::apply(commands);
    transaction_with(ws, commands, restoring, |ws, step| {
        #[cfg(feature = "fault-injection")]
        if rollback_fails {
            return Err(CommandError::Internal);
        }
        single(ws, step, true)
    })
}

/// Test seam (feature `fault-injection`, per thread): the next transaction after `skip` others
/// has command `at` replaced by one that is refused and, if `rollback_fails`, every rollback
/// step refused too, which is what a wrong inverse does. One shot.
#[cfg(feature = "fault-injection")]
pub mod fault {
    use std::cell::Cell;

    use super::{Command, CueId};

    thread_local! {
        static NEXT: Cell<Option<(usize, usize, bool)>> = const { Cell::new(None) };
    }

    pub fn inject(skip: usize, at: usize, rollback_fails: bool) {
        NEXT.with(|n| n.set(Some((skip, at, rollback_fails))));
    }

    pub(super) fn apply(mut commands: Vec<Command>) -> (Vec<Command>, bool) {
        let Some((skip, at, rollback_fails)) = NEXT.with(Cell::take) else {
            return (commands, false);
        };
        if skip > 0 {
            NEXT.with(|n| n.set(Some((skip - 1, at, rollback_fails))));
            return (commands, false);
        }
        if let Some(command) = commands.get_mut(at) {
            *command = Command::RemoveCue {
                id: CueId(uuid::Uuid::from_u128(u128::MAX)),
            };
        }
        (commands, rollback_fails)
    }
}

/// [`transaction`] with the rollback's `apply` as a parameter, so a test can make it fail.
fn transaction_with(
    ws: &mut Workspace,
    commands: Vec<Command>,
    restoring: bool,
    undo: impl FnMut(&mut Workspace, Command) -> Result<Inverse, CommandError>,
) -> Result<Inverse, CommandError> {
    let mut undo_steps = Vec::with_capacity(commands.len());
    let last = commands.len().saturating_sub(1);
    // The show's ids and numbers, collected once for a run of adds and kept up to date by them;
    // any other command may change them, so it lets them go.
    let mut taken: Option<Taken> = None;
    // Adds side by side, held back and put in together.
    let mut run = Run::default();
    // Of many cues' new values (the undo of a batch edit) no cue moves, so all are found at once.
    let values = commands.iter().map(|command| match command {
        Command::SetCueProperty { id, .. } => Some(*id),
        _ => None,
    });
    let paths = values
        .collect::<Option<Vec<_>>>()
        .map(|ids| find_paths(ws, ids));
    for (index, command) in commands.into_iter().enumerate() {
        let adds = matches!(command, Command::AddCue { .. } | Command::Paste { .. });
        // Anything but the next add of the run sees the workspace with the held-back cues in.
        let flushed = if adds && run.continues(&command) {
            Ok(())
        } else {
            flush(ws, &mut run, &mut undo_steps)
        };
        let applied = flushed.and_then(|()| {
            if adds {
                let taken = taken.get_or_insert_with(|| Taken::of(ws));
                add(ws, command, restoring, taken, &mut run)
            } else {
                taken = None;
                match (command, &paths) {
                    (Command::SetCueProperty { id, property }, Some(paths)) => {
                        let path = paths.get(&id).ok_or(CommandError::CueNotFound(id))?;
                        set_property_at(ws, path, id, property, restoring)
                    }
                    (command, _) => single(ws, command, restoring),
                }
            }
        });
        // The last command puts the cues still held back in.
        let applied = applied.and_then(|inverse| {
            undo_steps.push(inverse);
            if index == last {
                flush(ws, &mut run, &mut undo_steps)
            } else {
                Ok(())
            }
        });
        if let Err(error) = applied {
            // Before the rollback, so the adds' inverses find their cues; any that cannot go
            // in are dropped from the steps to undo.
            let _ = flush(ws, &mut run, &mut undo_steps);
            let source = Box::new(error);
            roll_back(ws, undo_steps, undo).map_err(|rollback| CommandError::RollbackFailed {
                index,
                source: source.clone(),
                rollback: Box::new(rollback),
            })?;
            return Err(CommandError::InTransaction { index, source });
        }
    }
    // Undo in reverse order. A step that is itself a transaction (batch edits) is spliced in,
    // so inverses never nest.
    let commands = undo_steps
        .into_iter()
        .rev()
        .flat_map(|step| match step {
            Command::Transaction { commands } => commands,
            other => vec![other],
        })
        .collect();
    Ok(Command::Transaction { commands })
}

/// Puts the cues `run` holds back in. If they cannot be, the adds that held them are dropped
/// from `undo_steps` (they changed nothing) and the transaction fails.
fn flush(
    ws: &mut Workspace,
    run: &mut Run,
    undo_steps: &mut Vec<Inverse>,
) -> Result<(), CommandError> {
    run.flush(ws).map_err(|lost| {
        undo_steps.truncate(undo_steps.len().saturating_sub(lost));
        CommandError::Internal
    })
}

/// Applies `undo_steps` newest first; a step that is a transaction (the inverse of a paste or
/// batch edit) is applied in its own order. Each step runs on exactly the state its command
/// left, so it is never refused unless a command's inverse is wrong. If one is, rolling back
/// stops there: the workspace is valid (every command is atomic) but partly changed, and the
/// error says so.
fn roll_back(
    ws: &mut Workspace,
    undo_steps: Vec<Inverse>,
    mut apply: impl FnMut(&mut Workspace, Command) -> Result<Inverse, CommandError>,
) -> Result<(), CommandError> {
    for step in undo_steps.into_iter().rev() {
        let commands = match step {
            Command::Transaction { commands } => commands,
            other => vec![other],
        };
        for command in commands {
            apply(ws, command)?;
        }
    }
    Ok(())
}

/// `AddCue` and `Paste`, checked against `taken` (the workspace's ids and numbers), which then
/// holds the added cues' too. Atomic; anything else is [`single`].
fn add(
    ws: &mut Workspace,
    command: Command,
    restoring: bool,
    taken: &mut Taken,
    run: &mut Run,
) -> Result<Inverse, CommandError> {
    match command {
        Command::AddCue {
            at,
            mut cue,
            auto_number,
        } => {
            if auto_number && ws.settings.auto_number_new_cues {
                let (before, after) = run.neighbours(ws, &at);
                cue.number = next_number_between(ws, before, after, taken)?;
            }
            if !restoring {
                ws.clamp_new_cues(std::slice::from_mut(&mut cue));
                // A cue made while the setting is on loads itself (QLab 5, manual p. 128); a
                // paste is a copy and keeps what it had, an undo puts back what was there.
                if ws.settings.new_cues_auto_load {
                    walk_mut(std::slice::from_mut(&mut cue), &mut |c| c.auto_load = true);
                }
            }
            let id = cue.id;
            insert(ws, &at, vec![cue], restoring, taken, run)?;
            Ok(Command::RemoveCue { id })
        }
        Command::Paste { at, mut cues } => {
            if !restoring {
                ws.clamp_new_cues(&mut cues);
            }
            let ids: Vec<CueId> = cues.iter().map(|c| c.id).collect();
            insert(ws, &at, cues, restoring, taken, run)?;
            Ok(Command::Transaction {
                commands: ids
                    .into_iter()
                    .map(|id| Command::RemoveCue { id })
                    .collect(),
            })
        }
        other => single(ws, other, restoring),
    }
}

/// Everything except a plain transaction. Each arm is atomic.
fn single(ws: &mut Workspace, command: Command, restoring: bool) -> Result<Inverse, CommandError> {
    match command {
        Command::AddCue { .. } | Command::Paste { .. } => {
            let mut taken = Taken::of(ws);
            let mut run = Run::default();
            let inverse = add(ws, command, restoring, &mut taken, &mut run)?;
            // Nothing is in yet if this fails: the add is refused whole.
            run.flush(ws).map_err(|_| CommandError::Internal)?;
            Ok(inverse)
        }
        Command::PasteClipboard { .. } => Err(CommandError::NotPrepared),
        Command::RemoveCue { id } => remove(ws, id),
        Command::MoveCue { id, index } => {
            let path = find_path(ws, id).ok_or(CommandError::CueNotFound(id))?;
            let from = position_of(ws, &path).ok_or(CommandError::Internal)?;
            let to = Position {
                index,
                ..from.clone()
            };
            relocate(ws, id, &path, &to)?;
            if to == from {
                return Ok(no_change());
            }
            Ok(Command::MoveCue {
                id,
                index: from.index,
            })
        }
        Command::ReparentCue { id, to } => {
            let path = find_path(ws, id).ok_or(CommandError::CueNotFound(id))?;
            let from = position_of(ws, &path).ok_or(CommandError::Internal)?;
            let tile_and_mode =
                |ws: &Workspace| ws.find_cue(id).map(|c| (c.cart_position, c.continue_mode));
            let before = tile_and_mode(ws);
            relocate(ws, id, &path, &to)?;
            let after = tile_and_mode(ws);
            if to == from && before == after {
                return Ok(no_change());
            }
            // Entering or leaving a cart changes the cue's tile and may clear its continue
            // mode: the undo puts both back, after the move back.
            let mut commands = vec![Command::ReparentCue { id, to: from }];
            if let (Some((tile, mode)), Some((tile_now, mode_now))) = (before, after) {
                if mode != mode_now {
                    commands.push(Command::SetCueProperty {
                        id,
                        property: CueProperty::ContinueMode { value: mode },
                    });
                }
                if let Some(tile) = tile
                    && tile_now != Some(tile)
                {
                    commands.push(Command::MoveCartCue { id, to: tile });
                }
            }
            Ok(match <[Command; 1]>::try_from(commands) {
                Ok([only]) => only,
                Err(commands) => Command::Transaction { commands },
            })
        }
        Command::MoveCartCue { id, to } => cart::move_cart_cue(ws, id, to),
        Command::SwapCartCues { a, b } => cart::swap_cart_cues(ws, a, b),
        Command::SetCueProperty { id, property } => set_property(ws, id, property, restoring),
        Command::BatchSet { ids, property } => {
            if matches!(
                property,
                CueProperty::Kind { .. } | CueProperty::KindFields { .. }
            ) {
                return Err(CommandError::NotBatchable);
            }
            batch_set(ws, ids, &property, restoring)
        }
        Command::SetCueNumbers { numbers } => set_numbers(ws, numbers),
        Command::Renumber {
            ids,
            start,
            increment,
            prefix,
            suffix,
        } => renumber(ws, &ids, start, increment, &prefix, &suffix),
        Command::SetCueTemplate { kind, template } => {
            set_template(ws, &kind, template.map(|t| *t), restoring)
        }
        Command::SetCueTemplateProperty { kind, property } => {
            set_template_property(ws, &kind, property, restoring)
        }
        Command::Transaction { .. } => Err(CommandError::NestedTransaction),
        other => apply_model(ws, &other, restoring).unwrap_or(Err(CommandError::Internal)),
    }
}

// ---------------------------------------------------------------------------------------------
// Checks shared by the commands above

/// Turns issues a command would introduce into a refusal, but for those that only report
/// ([`IssueKind::is_kept_state`]).
fn refuse(issues: Vec<ValidationIssue>) -> Result<(), CommandError> {
    let issues: Vec<ValidationIssue> = issues
        .into_iter()
        .filter(|issue| !issue.kind.is_kept_state())
        .collect();
    if issues.is_empty() {
        Ok(())
    } else if issues
        .iter()
        .any(|issue| issue.kind == IssueKind::NestingTooDeep)
    {
        Err(CommandError::NestingTooDeep)
    } else {
        Err(CommandError::InvalidCue(issues))
    }
}

// ---------------------------------------------------------------------------------------------
// Paste

/// Makes a copy of `clipboard` that [`Command::Paste`] accepts in `workspace`, which may be a
/// different workspace from the one it was copied in (ED-05). `new_id` supplies a fresh id for
/// every cue, children included; core cannot make ids itself.
///
/// - Targets (and a Target cue's new target) inside the copied set follow to the copies; other
///   targets are kept if the cue exists in `workspace` and cleared if not.
/// - Numbers already used in `workspace` (or earlier in the copy) are cleared.
/// - A cue whose id is not in `workspace` (and not earlier in the copy) keeps it: it was cut
///   and is gone, so pasting it moves it, with its timecode trigger. Every other cue gets a
///   fresh id (the original is still there, or a copy of it already was pasted) and its
///   timecode trigger is off with a start of 0:00:00:00, as a new cue's (CUE-09): two cues on
///   one frame would start together. Reusing the id makes the next paste of the same clipboard
///   see the cue present, so it is a copy; undoing the paste removes the cue, so a paste after
///   the undo moves it again.
/// - An Audio cue's patch, a Mic cue's patches or a Network cue's destination missing from
///   `workspace` becomes the workspace's first one, if it has any. A Network cue with no patch
///   (the nil id) keeps none, as a Mic or Video cue with none does.
/// - Effects keep their ids, which are each cue's own: a Fade cue names its target's effects by
///   them, so it finds them in the original and in a copy of it alike.
///
/// Fails only if the clipboard is nested deeper than [`MAX_GROUP_DEPTH`].
pub fn prepare_paste(
    workspace: &Workspace,
    clipboard: &[Cue],
    mut new_id: impl FnMut() -> CueId,
) -> Result<Vec<Cue>, CommandError> {
    if height(clipboard, MAX_GROUP_DEPTH) > MAX_GROUP_DEPTH {
        return Err(CommandError::NestingTooDeep);
    }
    let mut existing = HashSet::new();
    let mut used_numbers = HashSet::new();
    for list in &workspace.cue_lists {
        visit(&list.cues, &mut |cue| {
            existing.insert(cue.id);
            if let Some(number) = &cue.number {
                used_numbers.insert(number.clone());
            }
        });
    }
    let mut cues = clipboard.to_vec();
    let mut renamed = HashMap::new();
    // Ids a moved cue keeps; `taken` also holds them, so a clipboard that repeats an id moves one.
    let mut moved = HashSet::new();
    let mut taken = existing.clone();
    walk_mut(&mut cues, &mut |cue| {
        let id = if taken.insert(cue.id) {
            moved.insert(cue.id);
            cue.id
        } else {
            new_id()
        };
        renamed.insert(cue.id, id);
        cue.id = id;
    });
    // A target copied too is its copy; one that is here, a list or cart included, stays.
    let lists: HashSet<CueId> = (workspace.cue_lists.iter())
        .map(|l| l.id.as_target())
        .collect();
    let kept = |target: CueId| {
        (renamed.get(&target).copied())
            .or_else(|| (existing.contains(&target) || lists.contains(&target)).then_some(target))
    };
    let patches: HashSet<PatchId> = workspace.patches.iter().map(|p| p.id).collect();
    let network_patches: HashSet<NetworkPatchId> =
        workspace.network_patches.iter().map(|p| p.id).collect();
    let first_patch = workspace.patches.first().map(|p| p.id);
    let first_network = workspace.network_patches.first().map(|p| p.id);
    let input_patches: HashSet<crate::model::InputPatchId> =
        workspace.input_patches.iter().map(|p| p.id).collect();
    let first_input = workspace.input_patches.first().map(|p| p.id);

    walk_mut(&mut cues, &mut |cue| {
        if let Some(number) = &cue.number
            && (number.is_empty() || !used_numbers.insert(number.clone()))
        {
            cue.number = None;
        }
        if !moved.contains(&cue.id) {
            cue.triggers.timecode = crate::TimecodeTrigger::default();
        }
        if let Some(target) = cue.kind.target() {
            cue.kind.set_target(kept(target));
        }
        if let CueKind::Target { new_target, .. } = &mut cue.kind
            && let Some(new) = *new_target
        {
            *new_target = kept(new);
        }
        match &mut cue.kind {
            CueKind::Audio { patch, .. } if !patches.contains(patch) => {
                if let Some(first) = first_patch {
                    *patch = first;
                }
            }
            // A Mic cue's "none" stays none, for each of its patches; one this workspace lacks
            // becomes its first.
            CueKind::Mic {
                patch, input_patch, ..
            } => {
                if patch.is_some_and(|p| !patches.contains(&p)) && first_patch.is_some() {
                    *patch = first_patch;
                }
                if input_patch.is_some_and(|p| !input_patches.contains(&p)) && first_input.is_some()
                {
                    *input_patch = first_input;
                }
            }
            // A Video cue's "none" stays none; a patch this workspace lacks becomes its first.
            CueKind::Video { sound, .. } if sound.patch.is_some_and(|p| !patches.contains(&p)) => {
                if let Some(first) = first_patch {
                    sound.patch = Some(first);
                }
            }
            // The nil id is the inspector's deliberate "no patch": it stays, so the copy is as
            // broken (and as visibly so) as the original, not silently aimed at another device.
            CueKind::Network { destination, .. }
                if !destination.0.is_nil() && !network_patches.contains(destination) =>
            {
                if let Some(first) = first_network {
                    *destination = first;
                }
            }
            _ => {}
        }
    });
    Ok(cues)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::WorkspaceId;
    use uuid::Uuid;

    fn list(n: u128) -> CueListId {
        CueListId(Uuid::from_u128(n))
    }

    fn sample() -> Workspace {
        Workspace::new_empty(
            WorkspaceId(Uuid::from_u128(1)),
            list(1),
            PatchId(Uuid::from_u128(1)),
            NetworkPatchId(Uuid::from_u128(1)),
        )
    }

    /// A rollback step that is refused (only a wrong inverse could be) stops the rollback and
    /// says so, with both errors; it does not panic, even in a debug build, and the workspace
    /// is left as far as the rollback got: valid, partly changed.
    #[test]
    fn a_refused_rollback_step_is_reported_not_hidden() {
        let mut ws = sample();
        let commands = vec![
            Command::RenameCueList {
                id: list(1),
                name: "Renamed".into(),
            },
            Command::AddCueList {
                index: 1,
                id: list(2),
                name: "Second".into(),
            },
            Command::RemoveCueList { id: list(99) },
        ];
        let mut calls = Vec::new();
        let error = transaction_with(&mut ws, commands, false, |_, step| {
            calls.push(step);
            Err(CommandError::Internal)
        })
        .unwrap_err();
        assert_eq!(
            error,
            CommandError::RollbackFailed {
                index: 2,
                source: Box::new(CommandError::CueListNotFound(list(99))),
                rollback: Box::new(CommandError::Internal),
            }
        );
        // Newest first, and nothing after the refused step.
        assert_eq!(calls, vec![Command::RemoveCueList { id: list(2) }]);
        assert_eq!(ws.cue_lists.len(), 2);
        assert_eq!(ws.cue_lists.first().unwrap().name, "Renamed");
        assert!(error.to_string().contains("partly changed"));
    }

    /// Regression: a rollback whose steps all succeed but do not restore the workspace (a wrong
    /// inverse) panicked in debug builds, where release builds returned the error. Every build
    /// now returns the command's refusal and does not panic.
    #[test]
    fn an_inexact_rollback_returns_the_refusal_in_every_build() {
        let mut ws = sample();
        let commands = vec![
            Command::RenameCueList {
                id: list(1),
                name: "Renamed".into(),
            },
            Command::RemoveCueList { id: list(99) },
        ];
        let error = transaction_with(&mut ws, commands, false, |ws, _| {
            single(
                ws,
                Command::RenameCueList {
                    id: list(1),
                    name: "Wrong".into(),
                },
                true,
            )
        })
        .unwrap_err();
        assert_eq!(
            error,
            CommandError::InTransaction {
                index: 1,
                source: Box::new(CommandError::CueListNotFound(list(99))),
            }
        );
    }

    /// Steps are undone newest first; a step that is a transaction (the inverse of a paste or a
    /// batch edit) is applied in its own order, not reversed.
    #[test]
    fn rollback_applies_steps_newest_first_and_a_transaction_step_in_its_own_order() {
        let mut ws = sample();
        let name = |n: &str| Command::RenameCueList {
            id: list(1),
            name: n.into(),
        };
        let steps = vec![
            name("a"),
            Command::Transaction {
                commands: vec![name("b"), name("c")],
            },
            name("d"),
        ];
        let mut seen = Vec::new();
        roll_back(&mut ws, steps, |ws, step| {
            seen.push(step.clone());
            single(ws, step, true)
        })
        .unwrap();
        assert_eq!(seen, vec![name("d"), name("b"), name("c"), name("a")]);
        assert_eq!(ws.cue_lists.first().unwrap().name, "a");
    }
}
