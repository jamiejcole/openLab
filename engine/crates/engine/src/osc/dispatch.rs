// SPDX-License-Identifier: GPL-3.0-or-later

//! OSC address -> the inputs the UI sends and the replies QLab 5 gives.
//! Two steps so that nothing about the show is revealed before the peer's passcode is checked:
//! [`parse_address`] looks at the address text only; [`resolve`] looks cues up and builds the
//! inputs and replies.

use std::borrow::Cow;
use std::ops::ControlFlow;

use openlab_core::protocol::{ClientMessage, DocId, Request, RequestId, TransportAction};
use openlab_core::{
    Command, ContinueMode, CueColor, CueId, CueListId, CueProperty, FillStyle, LevelParam,
    MAX_CROP, MAX_CUE_LAYER, MAX_DB, MAX_FADE_VALUE, MAX_PANIC_DURATION, MAX_PLAYBACK_RATE,
    MAX_SCALE, MAX_SEND_RATE, MAX_TEXT_CUE_BYTES, MAX_TIME, MAX_TRANSLATION, MIN_PLAYBACK_RATE,
    MIN_SEND_RATE, MediaRef, NumberAssignment, OSC_DICTIONARY_SHAPES, OscAccess, OscControlAction,
    OscRight, OscRights, PatchId, SILENCE_DB, TargetType, WorkspaceId,
};
use rosc::{OscMessage, OscType};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::events::Listening;
use super::pattern::{CuePattern, PatternError, has_pattern_chars};
use super::words::{Doomed, ShowWord};
use crate::control::ahead::CalledOff;

/// Longest address accepted.
pub const MAX_ADDRESS_BYTES: usize = 256;
/// Most `/`-separated parts in an address, those of a `/workspace/{id}` before it not counted.
pub const MAX_ADDRESS_PARTS: usize = 8;
/// Most cues one message may act on or answer for through a pattern (`/cue/*/...`) or
/// `/cue/active/...`. The rest are left out and counted.
pub const MAX_MATCHES: usize = 1024;
/// Most values one `valuesForKeys` asks for, over all the cues its pattern reaches: a read of
/// everything of everything must not hold up a GO behind it.
pub const MAX_VALUES: usize = 16 * 1024;

/// What the dispatcher needs to know about the open show. The runtime implements it over the
/// OSC task's copy of the workspace; tests use a stand-in. The methods with a default are
/// answered "nothing there" until a show says otherwise.
pub trait OscShow {
    fn workspace_id(&self) -> WorkspaceId;
    fn workspace_name(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed("")
    }
    /// The passcode table: what a peer may do without `/connect` and with each passcode.
    fn access(&self) -> &OscAccess;
    /// Whether OSC may reach this workspace at all (Workspace Settings, OSC): off, every message
    /// to it, `/connect` included, is `denied`.
    fn enabled(&self) -> bool {
        true
    }
    /// The cue list `/go` and `/playhead` act on: the one whose playhead was last moved (QLab:
    /// the list on display).
    fn active_list(&self) -> Option<CueListId>;
    /// Whether the playheads and the active list are the engine's as they are. If not, what acts on them
    /// is not worked out here: it goes on as [`OscInput::Here`].
    fn knows_place(&self) -> bool {
        true
    }
    /// The cue with exactly this number, in any list, at any depth.
    fn cue_by_number(&self, number: &str) -> Option<CueId>;
    fn cue_exists(&self, id: CueId) -> bool;
    /// The value `/cue/{n}/{field}` reports; `None` when the cue has no such field.
    fn cue_property(&self, id: CueId, field: CueField) -> Option<Value>;
    /// [`Self::cue_property`] of each of `fields` the cue has, by the name beside it. `None`: no such cue.
    fn cue_properties(
        &self,
        id: CueId,
        fields: &[(String, CueField)],
    ) -> Option<Map<String, Value>> {
        let value = |(name, field): &(String, CueField)| {
            self.cue_property(id, *field).map(|v| (name.clone(), v))
        };
        Some(fields.iter().filter_map(value).collect())
    }
    /// What setting `field` of `id` to `to` comes to where that hangs on what the cue has now: one level
    /// of its levels ([`CueField::Level`]), or its loop turned off ([`CueField::InfiniteLoop`]). `None`:
    /// the cue does not take it.
    fn worked_out(&self, _id: CueId, _field: CueField, _to: Setting) -> Option<CueProperty> {
        None
    }
    /// What `field` of `id` comes to `by` further on from the value it has now, a list of choices going
    /// round at its ends. `None`: it has no value to count from, or there is nothing that far. The plain
    /// write's own limits are not judged here. Asked only where [`Self::knows_place`].
    fn stepped(&self, _id: CueId, _field: CueField, _by: f64) -> Option<f64> {
        None
    }
    /// What `field` of `id` is now, as heard or seen, whatever is saved; the saved value where nothing
    /// else rules it. `None`: the cue has none. Off [`Self::knows_place`] it only says whether it has.
    fn live_value(&self, id: CueId, field: CueField) -> Option<Value> {
        self.cue_property(id, field)
    }
    /// What `field` of `id` comes to `by` further on from [`Self::live_value`]; at a limit it stays there.
    /// Asked only where [`Self::knows_place`].
    fn live_stepped(&self, _id: CueId, _field: CueField, _by: f64) -> Option<f64> {
        None
    }
    /// Whether the show has a folder, which a file named without its own is looked for in.
    fn has_folder(&self) -> bool {
        true
    }
    /// What writing `text` as the cue target of `id` sets ([`CueField::CueTargetNumber`] or
    /// [`CueField::CueTargetId`]): a cue, list or cart, or `Some(None)` for none. `None`: refused, as
    /// the cue takes no target, or not that one, or nothing is called so.
    fn new_target(&self, _id: CueId, _field: CueField, _text: &str) -> Option<Option<CueId>> {
        None
    }
    /// The direct child of the playlist `group` that `text` names: by unique id for
    /// [`CueField::PlaylistCurrentCueId`], else by number. `None`: no playlist, or no child of it.
    fn playlist_child(&self, _group: CueId, _field: CueField, _text: &str) -> Option<CueId> {
        None
    }
    /// Whether `id`'s kind has `field` to write (a duration only on Wait, Fade and Network cues).
    fn writable(&self, _id: CueId, _field: CueField) -> bool {
        true
    }
    /// Whether writing `field` of `id` changes anything now. QLab answers a write that has no
    /// effect (a 1D fade's start value on a cue not set to a 1D fade) without an error and
    /// without a change.
    fn writes_take_effect(&self, _id: CueId, _field: CueField) -> bool {
        true
    }
    /// The cue list that holds `cue` directly, not inside a group: a playhead only rests on such
    /// a cue.
    fn top_level_list(&self, _cue: CueId) -> Option<CueListId> {
        None
    }
    /// The cue the list's playhead is on.
    fn playhead(&self, _list: CueListId) -> Option<CueId> {
        None
    }
    fn list_name(&self, _list: CueListId) -> Option<String> {
        None
    }
    /// The cue list (a cart above all) with exactly this number, for `/cue/{number}/...` when
    /// no cue has it.
    fn list_by_number(&self, _number: &str) -> Option<CueListId> {
        None
    }
    /// The list's number; `None` when it has none (or there is no such list).
    fn list_number(&self, _list: CueListId) -> Option<String> {
        None
    }
    /// The value `field` of a list or cart named itself reports; `None` when a list has none.
    fn list_property(&self, _list: CueListId, _field: CueField) -> Option<Value> {
        None
    }
    /// The grid of the cart `list`; `None` for a cue list (or no such list).
    fn cart_grid(&self, _list: CueListId) -> Option<openlab_core::CartGrid> {
        None
    }
    /// Cues that are running (any state but idle, loaded and paused; a broken cue is not), and
    /// with `include_paused` the paused ones too, in workspace order.
    fn running_cues(&self, _include_paused: bool) -> Vec<CueId> {
        Vec::new()
    }
    /// Calls `visit` with every cue list and every cue (lists in order, each followed by its cues
    /// depth first) and its number text (empty for one without a number), until it breaks.
    fn visit_targets(&self, _visit: &mut dyn FnMut(Target, &str) -> ControlFlow<()>) {}
    /// Whether the workspace's live fade preview is on (what `/liveFadePreview` reads).
    fn live_fade_preview(&self) -> bool {
        false
    }
    /// Whether the workspace is in Show Mode (what `/showMode` reads).
    fn show_mode(&self) -> bool {
        false
    }
    /// Whether the workspace's always audition is on (what `/alwaysAudition` reads).
    fn always_audition(&self) -> bool {
        false
    }
    /// Whether the audition window of every stage is open (what `/auditionMonitors` reads);
    /// `None` where there is no video output, so there are none to open.
    fn audition_windows(&self) -> Option<bool> {
        Some(false)
    }
    /// Whether a cue in the list or cart `list` is auditioning.
    fn list_auditions(&self, _list: CueListId) -> bool {
        false
    }
    /// The workspace action whose custom OSC address is exactly `path` (Workspace Settings,
    /// Controls, OSC).
    fn osc_control(&self, _path: &str) -> Option<OscControlAction> {
        None
    }
    /// The capture wait under way (`document.osc_capture`): the next message that reaches the
    /// workspace is taken for it.
    fn osc_capture(&self) -> Option<u64> {
        None
    }
    /// The cue as QLab's cue objects in `/runningCues` and friends.
    fn cue_object(&self, _id: CueId, _form: Form) -> Option<Value> {
        None
    }
    /// Every cue list as such an object, each with its cues under `cues` if `form` has those.
    fn cue_lists_object(&self, _form: Form) -> Value {
        json!([])
    }
    /// The first cue of `list`, in its order and at any depth, that runs or is paused.
    fn first_active(&self, _list: CueListId) -> Option<CueId> {
        None
    }
    /// The folder of the show file; empty for a show not saved yet.
    fn base_path(&self) -> String {
        String::new()
    }
    /// The seconds until double-GO protection takes a GO again; 0 if it does now.
    fn go_window(&self) -> f64 {
        0.0
    }
}

/// What a value that hangs on the rest of the cue is set to ([`OscShow::worked_out`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Setting {
    Db(f64),
    On(bool),
    Seconds(f64),
}

/// One open workspace as the dispatcher sees it: the engine's doc and its show. A call gets every
/// open doc, in open order (an un-prefixed message goes to each).
#[derive(Clone, Copy)]
pub struct DocShow<'a> {
    pub doc: DocId,
    pub show: &'a dyn OscShow,
}

/// What `/workspace/{id}` names.
#[derive(Clone, Copy)]
pub enum Named<'a> {
    Doc(DocShow<'a>),
    /// No open doc has that id or name.
    None,
    /// No doc has that id, and several have that name. Nothing is guessed: a copy of a show
    /// (a Finder duplicate) keeps its name, and a GO must not fire the backup instead of the
    /// running show.
    Ambiguous,
}

/// The doc `/workspace/{id}` names: the one with that id, as replies write it (upper case), else
/// the only one whose name is exactly that (QLab 5: "{id} may be either the display name of the
/// workspace ... or the unique ID").
pub fn find_doc<'a>(docs: &[DocShow<'a>], id: &str) -> Named<'a> {
    if let Some(doc) = docs.iter().find(|d| upper(d.show.workspace_id()) == id) {
        return Named::Doc(*doc);
    }
    let mut named = docs.iter().filter(|d| d.show.workspace_name() == id);
    match (named.next(), named.next()) {
        (Some(doc), None) => Named::Doc(*doc),
        (Some(_), Some(_)) => Named::Ambiguous,
        _ => Named::None,
    }
}

/// What a pattern can match: a cue list (its number is empty) or a cue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    List(CueListId),
    Cue(CueId),
}

/// The cue properties OSC reads and writes. The `Is...` ones and `UniqueId` are read-only, as are the rest that
/// [`set_field`] takes nothing for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueField {
    Name,
    Number,
    Notes,
    PreWait,
    PostWait,
    /// A Wait or Fade cue's duration (written), any other cue's action length where known (read).
    Duration,
    Armed,
    Flagged,
    UniqueId,
    IsLoaded,
    IsRunning,
    IsPaused,
    IsBroken,
    /// Running or previewing on the audition outputs (PB-09); for a group, list or cart, whether a
    /// cue inside it is.
    IsAuditioning,
    IsChildAuditioning,
    /// A Video cue's geometry (VID-04; QLab 5's video cue messages, manual pp. 518-526):
    /// opacity 0 to 1, layer 0 to 1000, fill stage and its style (0 fit, 1 fill, 2 stretch),
    /// smoothing, the scale lock, and the crop of each edge in pixels.
    Opacity,
    Layer,
    FillStage,
    FillStyle,
    Smooth,
    PreserveAspectRatio,
    CropTop,
    CropBottom,
    CropLeft,
    CropRight,
    /// A Fade cue's path: smooth (true) or straight lines (QLab 5 manual p. 559).
    PathSmooth,
    /// What a Fade or Reset cue acts on: 0 its cue target, 1 an output patch (QLab 5 manual
    /// p. 570).
    TargetMode,
    /// The output patch a Fade or Reset cue aimed at a patch acts on, by unique id.
    PatchTargetId,
    /// The cue, cue list or cart a cue is aimed at, by number and by unique id (QLab 5 manual
    /// p. 462).
    CueTargetNumber,
    CueTargetId,
    /// A Network cue's fade: none (0), one value (1) or two (2) moving over its duration (QLab 5
    /// manual p. 555).
    FadeType,
    /// A 1D fade's start and end value (pp. 554-555).
    FadeFrom,
    FadeTo,
    /// How a fade's values are written: whole numbers (0) or floats (1) (p. 554).
    FadeNumberType,
    /// Messages a second a Network cue sends over its duration, 1 to 120 (p. 555).
    Fps,
    /// An Audio or Video cue's rate, 0.03 to 33, and whether its pitch is kept (AUD-13; QLab 5
    /// manual p. 512). A rate above 0 out of range is held at the nearest end.
    Rate,
    PreservePitch,
    /// A cart's cue's tile, `[row, column]` from 1; `[0, 0]` for a cue not in a cart (QLab 5
    /// manual pp. 458-461). Read-only.
    CartPosition,
    /// The cue a cue list's playhead stands on, by number and by unique id, `none` for none; a list
    /// answers, no cue or cart (pp. 480-481). Written with Control: it moves the playhead.
    Playhead,
    PlayheadId,
    /// A cart's rows and columns; read-only, and answered only by a cart (pp. 478-481).
    CartRows,
    CartColumns,
    /// What the cue is, and its name with nothing typed, as shown, and as the cue list shows it (QLab 5
    /// manual pp. 463, 469, 477). Read-only.
    Type,
    DefaultName,
    DisplayName,
    ListName,
    ColorName,
    LiveColorName,
    /// 0 none, 1 auto-continue, 2 auto-follow (p. 461).
    ContinueMode,
    CurrentDuration,
    /// Seconds since each part began, and that as a share of its whole length, 0 to 1; 0 while the part does
    /// not run.
    PreWaitElapsed,
    PercentPreWaitElapsed,
    ActionElapsed,
    PercentActionElapsed,
    PostWaitElapsed,
    PercentPostWaitElapsed,
    /// Its action itself runs, not a wait.
    IsActionRunning,
    /// An Override Controls switch holds back what it sends.
    IsOverridden,
    IsTailingOut,
    IsNextInPlaylist,
    /// It falls in its playlist's crossfade (p. 467). Read-only.
    IsCrossfadingOut,
    /// A playlist group's crossfade switch and its time in seconds (pp. 482-484).
    PlaylistCrossfade,
    PlaylistCrossfadeDuration,
    /// A playlist group's loop and shuffle switches (pp. 483-485).
    PlaylistLoop,
    PlaylistShuffle,
    /// The number or id of the cue a playlist group is on; writing it starts that child
    /// (p. 482).
    PlaylistCurrentCue,
    PlaylistCurrentCueId,
    IsChildFlagged,
    HasFileTargets,
    HasCueTargets,
    AllowsEditingDuration,
    FileTarget,
    /// The cues of a group, list or cart: whole or by their ids alone, with what is inside them or not
    /// (pp. 458-460).
    Children,
    ChildrenShallow,
    ChildIds,
    ChildIdsShallow,
    /// Several values at once, by a JSON list of words (pp. 477-478). Always a read.
    ValuesForKeys,
    /// The same by a JSON object: each word with the arguments its value is read with.
    ValuesForKeysWithArguments,
    /// The part of its file an Audio or Video cue plays, in seconds, and how often: the cue's own loop, which
    /// one with slices has none of (pp. 502-512).
    StartTime,
    EndTime,
    PlayCount,
    InfiniteLoop,
    /// A Text cue's text (p. 538).
    Text,
    /// Where a Video or Text cue's picture sits on its stage and how large: x and y, or one of them
    /// (pp. 528-533).
    Translation,
    TranslationX,
    TranslationY,
    Scale,
    ScaleX,
    ScaleY,
    /// One level in dB by input and output, 0 the main row or column (p. 504); `None`: named by the
    /// message's arguments.
    Level(Option<(u8, u8)>),
    Levels,
    /// The level of an output, 0 the main one (p. 514): the row of input 0.
    SliderLevel(Option<u8>),
    SliderLevels,
}

/// A switch of the Override Controls window, as OSC names it. Its bit in the engine's state word
/// is its place here: set while the switch is off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverrideSwitch {
    MidiInput,
    MidiOutput,
    MscInput,
    MscOutput,
    SysexInput,
    SysexOutput,
    /// What goes to other devices ([`Self::NetworkLocalOutput`]: to this computer).
    NetworkExternalOutput,
    TimecodeInput,
    TimecodeOutput,
    /// OSC and plain text from other devices, and from this computer.
    NetworkExternalInput,
    NetworkLocalInput,
    NetworkLocalOutput,
}

impl OverrideSwitch {
    pub const ALL: [Self; 12] = [
        Self::MidiInput,
        Self::MidiOutput,
        Self::MscInput,
        Self::MscOutput,
        Self::SysexInput,
        Self::SysexOutput,
        Self::NetworkExternalOutput,
        Self::TimecodeInput,
        Self::TimecodeOutput,
        Self::NetworkExternalInput,
        Self::NetworkLocalInput,
        Self::NetworkLocalOutput,
    ];

    /// The input switch a sender comes under: `own`, one at an address of this computer.
    pub fn of_sender(own: bool) -> Self {
        if own {
            Self::NetworkLocalInput
        } else {
            Self::NetworkExternalInput
        }
    }

    /// The output switch what is sent to a remote comes under: `own`, one at an address of this
    /// computer.
    pub fn of_receiver(own: bool) -> Self {
        if own {
            Self::NetworkLocalOutput
        } else {
            Self::NetworkExternalOutput
        }
    }

    /// The address that reads and sets it, and the one that flips it, after `/overrides/`.
    pub fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::MidiInput => ("midiInputEnabled", "toggleMidiInput"),
            Self::MidiOutput => ("midiOutputEnabled", "toggleMidiOutput"),
            Self::MscInput => ("mscInputEnabled", "toggleMscInput"),
            Self::MscOutput => ("mscOutputEnabled", "toggleMscOutput"),
            Self::SysexInput => ("sysexInputEnabled", "toggleSysexInput"),
            Self::SysexOutput => ("sysexOutputEnabled", "toggleSysexOutput"),
            Self::NetworkExternalOutput => (
                "networkExternalOutputEnabled",
                "toggleNetworkExternalOutput",
            ),
            Self::NetworkLocalOutput => ("networkLocalOutputEnabled", "toggleNetworkLocalOutput"),
            Self::TimecodeInput => ("timecodeInputEnabled", "toggleTimecodeInput"),
            Self::TimecodeOutput => ("timecodeOutputEnabled", "toggleTimecodeOutput"),
            Self::NetworkExternalInput => {
                ("networkExternalInputEnabled", "toggleNetworkExternalInput")
            }
            Self::NetworkLocalInput => ("networkLocalInputEnabled", "toggleNetworkLocalInput"),
        }
    }

    /// The state word `off` with this switch set to `enabled`.
    pub fn apply(self, off: u16, enabled: bool) -> u16 {
        if enabled {
            off & !self.bit()
        } else {
            off | self.bit()
        }
    }

    /// Its bit of the state word.
    pub fn bit(self) -> u16 {
        1 << self as u16
    }
}

/// What an accepted message asks the engine to do: the same inputs the UI sends.
#[derive(Clone, Debug, PartialEq)]
pub enum OscInput {
    Transport(TransportAction),
    Command(Box<Command>),
    /// A workspace setting that is no edit (live fade preview): the request the app sends.
    Request(Request),
    /// One Override Controls switch to set: no edit and no app request (the app's requests set
    /// several at once, which would undo one another here).
    Override {
        switch: OverrideSwitch,
        enabled: bool,
    },
    /// Something for where the operator is: the control loop works it out in its turn.
    Here(Box<Here>),
    /// Values of a cue for as long as it plays, which edit nothing (`/live`). The control loop's alone.
    Live {
        cue: CueId,
        values: Vec<(LevelParam, f64)>,
    },
    /// Makes this cue list the active one; its playhead stays. The control loop's alone.
    ActiveList(CueListId),
}

/// A message that acts on the active list, or on the cue at its playhead, or edits the show ([`ShowWord`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Here {
    pub address: Address,
    pub args: Vec<OscType>,
}

impl Here {
    /// Whether what `address` does hangs on where a playhead is or which list is active. Reads do not
    /// count: the copy answers them.
    fn is(address: &Address, args: &[OscType]) -> bool {
        use OscControlAction::{PanicAll, PauseAll, ResetAll, ResumeAll};
        match address {
            // With a string it names its cue.
            Address::Go | Address::AuditionGo(None) => {
                !matches!(args.first(), Some(OscType::String(_)))
            }
            Address::Cue {
                cue: CueRef::Selected | CueRef::Playhead,
                verb,
            } => !verb.reads(args),
            // Those with a number or an id name their cue.
            Address::Playhead(target) | Address::Select(target) => !matches!(
                target,
                PlayheadTarget::Number(_) | PlayheadTarget::Id(_) | PlayheadTarget::Selected
            ),
            // After the moves of that list's playhead sent before it.
            Address::ListPlayhead { .. } => true,
            Address::Cue {
                cue: CueRef::Number(_) | CueRef::Id(_),
                verb,
            } => verb.moves_playhead(args),
            Address::ActiveList { to, .. } => to.is_some() || !args.is_empty(),
            Address::Control(action) => {
                !matches!(action, PanicAll | PauseAll | ResumeAll | ResetAll)
            }
            // In Show Mode or not, never-saved or not: the show as it is in the message's turn says.
            Address::Show(word) => !word.is_read(args),
            _ => false,
        }
    }

    /// The address that edits, saves or switches the show, if it is one.
    pub fn word(&self) -> Option<&ShowWord> {
        match &self.address {
            Address::Show(word) => Some(word),
            _ => None,
        }
    }

    /// Whether it may take a cue out of the show or its group, or give one another number.
    pub(crate) fn restructures(&self) -> bool {
        self.word().is_some_and(ShowWord::restructures)
    }

    /// Whether it stops the cue it is for.
    pub fn stops_a_cue(&self) -> bool {
        matches!(
            self.address,
            Address::Control(OscControlAction::PanicSelected)
                | Address::Cue {
                    verb: Verb::Stop | Verb::HardStop | Verb::Panic | Verb::Reset,
                    ..
                }
        )
    }

    /// Whether it names its cue by a number; `None`: it is for the cue at the playhead.
    pub(crate) fn names_by_number(&self) -> Option<bool> {
        match &self.address {
            Address::Cue {
                cue: CueRef::Id(_), ..
            } => Some(false),
            Address::Cue {
                cue: CueRef::Number(_),
                ..
            } => Some(true),
            _ => None,
        }
    }

    /// Whether it edits the cue.
    pub(crate) fn writes(&self) -> bool {
        matches!(&self.address, Address::Cue { verb, .. }
            if verb.writes(&self.args) && !verb.is_live())
    }

    /// Whether it asks for a value of the moment, which only the control loop knows.
    pub fn asks_live(&self) -> bool {
        matches!(&self.address, Address::Cue { verb, .. }
            if verb.is_live() && verb.reads(&self.args))
    }

    /// Whether it moves the playhead of a list it names, which leaves the operator on theirs.
    pub(crate) fn names_its_list(&self) -> bool {
        match &self.address {
            Address::ListPlayhead { .. } => true,
            Address::Cue { verb, .. } => verb.moves_playhead(&self.args),
            _ => false,
        }
    }

    /// Whether it does nothing but stop or pause that cue.
    pub fn only_stops(&self) -> bool {
        match self.address {
            Address::Cue { verb, .. } => {
                verb == Verb::Pause || self.stops_a_cue() && verb != Verb::Reset
            }
            _ => self.stops_a_cue(),
        }
    }

    /// What [`crate::control::ahead::called_off`] says of what it asks for.
    pub(crate) fn called_off(&self, reset: bool) -> Option<CalledOff> {
        use OscControlAction as C;
        match &self.address {
            Address::Cue { verb, .. } if verb.moves_playhead(&self.args) => {
                reset.then_some(CalledOff::Done)
            }
            Address::Cue {
                verb:
                    Verb::Field(_) | Verb::Live(_) | Verb::Toggle(_) | Verb::Step { .. } | Verb::Reset,
                ..
            }
            | Address::ActiveList { .. }
            | Address::Show(_) => None,
            Address::Playhead(_)
            | Address::Select(_)
            | Address::ListPlayhead { .. }
            | Address::Control(
                C::PlayheadNext
                | C::PlayheadPrevious
                | C::PlayheadNextSequence
                | C::PlayheadPreviousSequence,
            ) => reset.then_some(CalledOff::Done),
            _ if self.only_stops() => Some(CalledOff::Done),
            _ => Some(CalledOff::Refused),
        }
    }
}

impl OscInput {
    /// The protocol message for it; the runtime picks the request id.
    pub fn into_client_message(self, id: RequestId) -> Option<ClientMessage> {
        Some(match self {
            Self::Transport(action) => ClientMessage::Transport { id, action },
            Self::Command(command) => ClientMessage::Command {
                id,
                command,
                coalesce: None,
            },
            Self::Request(request) => ClientMessage::Request { id, request },
            Self::Override { .. } | Self::Here(_) | Self::ActiveList(_) | Self::Live { .. } => {
                return None;
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayheadTarget {
    Next,
    Previous,
    NextSequence,
    PreviousSequence,
    /// Nothing stands by.
    None,
    /// The first cue of the list that runs or is paused.
    Active,
    /// Where it stands: the playhead is the selection here.
    Selected,
    Number(String),
    Id(CueId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CueRef {
    Number(String),
    Id(CueId),
    /// A number with pattern characters: every cue (and cue list) whose number matches.
    Pattern(String),
    /// `/cue/selected/...`: the cue at the active list's playhead (the engine has no separate
    /// selection; QLab's default "lock playhead to selection" makes them the same).
    Selected,
    /// `/cue/playhead/...`: the cue at the active list's playhead.
    Playhead,
    /// `/cue/active/...`: every running cue.
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Start,
    Stop,
    HardStop,
    Panic,
    Pause,
    Resume,
    Load,
    Reset,
    /// Moves a playing playlist group on to its next child, or back (p. 483).
    PlaylistNext,
    PlaylistPrevious,
    Preview,
    /// GO and preview on the audition outputs (PB-09).
    AuditionGo,
    AuditionPreview,
    /// Reads the field with no argument, writes it with one.
    Field(CueField),
    /// `/live` after a field: its value of the moment, read or set as [`Self::Field`] is, but nothing that
    /// is saved.
    Live(CueField),
    /// `/toggle` after a field that is a switch: flips it.
    Toggle(CueField),
    /// `/+` or `/-` after a field: that much more or less than it has now. `by` is the last part of the
    /// address, `None` where the step is the argument. `live`: with `/live` after it, from and to the value
    /// of the moment.
    Step {
        field: CueField,
        up: bool,
        by: Option<Amount>,
        live: bool,
    },
}

/// How far a [`Verb::Step`] goes, by the bits of the number so that addresses compare; no number, and no
/// finite one, is refused when it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Amount(u64);

impl Amount {
    fn of(value: f64) -> Self {
        Self(value.to_bits())
    }

    /// The last part of an address.
    fn read(part: &str) -> Self {
        Self::of(part.parse().unwrap_or(f64::NAN))
    }

    fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl Verb {
    /// The address part for the verb.
    pub fn name(self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::HardStop => "hardStop",
            Self::Panic => "panic",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Load => "load",
            Self::Reset => "reset",
            Self::PlaylistNext => "playlist/next",
            Self::PlaylistPrevious => "playlist/previous",
            Self::Preview => "preview",
            Self::AuditionGo => "auditionGo",
            Self::AuditionPreview => "auditionPreview",
            Self::Field(field) => return field.path(),
            Self::Live(field) => return format!("{}/live", field.path()).into(),
            Self::Toggle(field) => return format!("{}/toggle", field.path()).into(),
            Self::Step {
                field,
                up,
                by,
                live,
            } => {
                let sign = if up { '+' } else { '-' };
                let by = by.map_or(String::new(), |by| format!("/{}", by.get()));
                let live = if live { "/live" } else { "" };
                return format!("{}/{sign}{by}{live}", field.path()).into();
            }
        })
    }
}

impl CueField {
    pub fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Number => "number",
            Self::Notes => "notes",
            Self::PreWait => "preWait",
            Self::PostWait => "postWait",
            Self::Duration => "duration",
            Self::Armed => "armed",
            Self::Flagged => "flagged",
            Self::UniqueId => "uniqueID",
            Self::IsLoaded => "isLoaded",
            Self::IsRunning => "isRunning",
            Self::IsPaused => "isPaused",
            Self::IsBroken => "isBroken",
            Self::IsAuditioning => "isAuditioning",
            Self::IsChildAuditioning => "isChildAuditioning",
            Self::Opacity => "opacity",
            Self::Layer => "layer",
            Self::FillStage => "fillStage",
            Self::FillStyle => "fillStyle",
            Self::Smooth => "smooth",
            Self::PreserveAspectRatio => "preserveAspectRatio",
            Self::CropTop => "cropTop",
            Self::CropBottom => "cropBottom",
            Self::CropLeft => "cropLeft",
            Self::CropRight => "cropRight",
            Self::PathSmooth => "pathSmooth",
            Self::TargetMode => "targetMode",
            Self::PatchTargetId => "patchTargetID",
            Self::CueTargetNumber => "cueTargetNumber",
            Self::CueTargetId => "cueTargetID",
            Self::FadeType => "fadeType",
            Self::FadeFrom => "fadeFrom",
            Self::FadeTo => "fadeTo",
            Self::FadeNumberType => "fadeNumberType",
            Self::Fps => "fps",
            Self::Rate => "rate",
            Self::PreservePitch => "preservePitch",
            Self::CartPosition => "cartPosition",
            Self::Playhead => "playhead",
            Self::PlayheadId => "playheadID",
            Self::CartRows => "cartRows",
            Self::CartColumns => "cartColumns",
            Self::Type => "type",
            Self::DisplayName => "displayName",
            Self::DefaultName => "defaultName",
            Self::ListName => "listName",
            Self::ColorName => "colorName",
            Self::LiveColorName => "colorName/live",
            Self::ContinueMode => "continueMode",
            Self::CurrentDuration => "currentDuration",
            Self::PreWaitElapsed => "preWaitElapsed",
            Self::PercentPreWaitElapsed => "percentPreWaitElapsed",
            Self::PostWaitElapsed => "postWaitElapsed",
            Self::PercentPostWaitElapsed => "percentPostWaitElapsed",
            Self::ActionElapsed => "actionElapsed",
            Self::PercentActionElapsed => "percentActionElapsed",
            Self::IsActionRunning => "isActionRunning",
            Self::IsOverridden => "isOverridden",
            Self::IsTailingOut => "isTailingOut",
            Self::IsNextInPlaylist => "isNextInPlaylist",
            Self::IsCrossfadingOut => "isCrossfadingOut",
            Self::PlaylistCrossfade => "playlist/doCrossfade",
            Self::PlaylistCrossfadeDuration => "playlist/crossfade/duration",
            Self::PlaylistLoop => "playlist/doLoop",
            Self::PlaylistShuffle => "playlist/doShuffle",
            Self::PlaylistCurrentCue => "playlist/currentCue",
            Self::PlaylistCurrentCueId => "playlist/currentCueID",
            Self::IsChildFlagged => "isChildFlagged",
            Self::HasFileTargets => "hasFileTargets",
            Self::HasCueTargets => "hasCueTargets",
            Self::AllowsEditingDuration => "allowsEditingDuration",
            Self::FileTarget => "fileTarget",
            Self::Children => "children",
            Self::ChildrenShallow => "children/shallow",
            Self::ChildIds => "children/uniqueIDs",
            Self::ChildIdsShallow => "children/uniqueIDs/shallow",
            Self::ValuesForKeys => "valuesForKeys",
            Self::ValuesForKeysWithArguments => "valuesForKeysWithArguments",
            Self::Level(_) => "level",
            Self::SliderLevel(_) => "sliderLevel",
            Self::StartTime => "startTime",
            Self::EndTime => "endTime",
            Self::PlayCount => "playCount",
            Self::InfiniteLoop => "infiniteLoop",
            Self::Text => "text",
            Self::Translation => "translation",
            Self::TranslationX => "translation/x",
            Self::TranslationY => "translation/y",
            Self::Scale => "scale",
            Self::ScaleX => "scale/x",
            Self::ScaleY => "scale/y",
            Self::Levels => "levels",
            Self::SliderLevels => "sliderLevels",
        }
    }

    /// Its address part whole, with the row and column of the level it names.
    pub fn path(self) -> Cow<'static, str> {
        match self {
            Self::Level(Some((input, output))) => format!("level/{input}/{output}").into(),
            Self::SliderLevel(Some(output)) => format!("sliderLevel/{output}").into(),
            field => field.name().into(),
        }
    }

    /// How many arguments only say what is read.
    fn selectors(self) -> usize {
        match self {
            Self::Level(None) => 2,
            Self::SliderLevel(None) => 1,
            _ => 0,
        }
    }

    /// Whether writing it moves the playhead of a list, which is no edit.
    fn is_playhead(self) -> bool {
        matches!(self, Self::Playhead | Self::PlayheadId)
    }

    /// Whether it is on or off, so that `toggle` flips it.
    pub fn is_switch(self) -> bool {
        matches!(
            self,
            Self::Armed
                | Self::Flagged
                | Self::FillStage
                | Self::Smooth
                | Self::PreserveAspectRatio
                | Self::PathSmooth
                | Self::PreservePitch
                | Self::InfiniteLoop
                | Self::PlaylistCrossfade
                | Self::PlaylistLoop
                | Self::PlaylistShuffle
        )
    }

    /// How many choices it is one of, numbered from 0; `None` for all that is no list of choices.
    pub fn choices(self) -> Option<u8> {
        match self {
            Self::ContinueMode | Self::FillStyle | Self::FadeType => Some(3),
            Self::TargetMode | Self::FadeNumberType => Some(2),
            _ => None,
        }
    }

    /// Whether `/+` and `/-` move it: one number, time or level, or a list of choices (QLab 5's OSC
    /// dictionary says so of each).
    fn takes_steps(self) -> bool {
        self.choices().is_some()
            || matches!(
                self,
                Self::PreWait
                    | Self::PostWait
                    | Self::Duration
                    | Self::PlaylistCrossfadeDuration
                    | Self::StartTime
                    | Self::EndTime
                    | Self::PlayCount
                    | Self::Rate
                    | Self::Level(_)
                    | Self::SliderLevel(_)
                    | Self::Opacity
                    | Self::Layer
                    | Self::CropTop
                    | Self::CropBottom
                    | Self::CropLeft
                    | Self::CropRight
                    | Self::TranslationX
                    | Self::TranslationY
                    | Self::ScaleX
                    | Self::ScaleY
                    | Self::FadeFrom
                    | Self::FadeTo
                    | Self::Fps
            )
    }

    /// Whether `/live` after it reads and sets it for the moment alone. Of the lists it only reads.
    fn is_live(self) -> bool {
        matches!(
            self,
            Self::Level(_)
                | Self::Levels
                | Self::SliderLevel(_)
                | Self::SliderLevels
                | Self::Rate
                | Self::Opacity
                | Self::Translation
                | Self::TranslationX
                | Self::TranslationY
                | Self::Scale
                | Self::ScaleX
                | Self::ScaleY
        )
    }

    /// Whether it answers for the words of a list.
    fn is_values(self) -> bool {
        matches!(self, Self::ValuesForKeys | Self::ValuesForKeysWithArguments)
    }

    /// The field and what is left of `args` once those that only name a level are taken into it. `None`:
    /// they name none.
    fn select(self, args: &[OscType]) -> Option<(Self, &[OscType])> {
        Some(match (self, args) {
            (Self::Level(None), [input, output, rest @ ..]) => {
                let place = (index_arg(input)?, index_arg(output)?);
                (Self::Level(Some(place)), rest)
            }
            (Self::SliderLevel(None), [output, rest @ ..]) => {
                (Self::SliderLevel(Some(index_arg(output)?)), rest)
            }
            (Self::Level(None) | Self::SliderLevel(None), _) => return None,
            _ => (self, args),
        })
    }

    /// Whether a message about it with `args` asks for its value, by how many there are.
    fn is_read(self, args: &[OscType]) -> bool {
        args.len() <= self.selectors() || self.is_values()
    }
}

impl Verb {
    /// Whether it changes a property of its cue.
    pub fn writes(self, args: &[OscType]) -> bool {
        match self {
            Self::Field(field) => !field.is_playhead() && !field.is_read(args),
            Self::Live(field) => !field.is_read(args),
            Self::Toggle(_) | Self::Step { .. } => true,
            _ => false,
        }
    }

    /// Whether it moves the playhead of the list it is for.
    fn moves_playhead(self, args: &[OscType]) -> bool {
        matches!(self, Self::Field(field) if field.is_playhead() && !field.is_read(args))
    }

    /// Whether it asks for one.
    fn reads(self, args: &[OscType]) -> bool {
        matches!(self, Self::Field(field) | Self::Live(field) if field.is_read(args))
    }

    /// Whether it is for the moment alone.
    fn is_live(self) -> bool {
        matches!(self, Self::Live(_) | Self::Step { live: true, .. })
    }
}

/// The queries about the workspace as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query {
    RunningCues(Form),
    RunningOrPausedCues(Form),
    SelectedCues(Form),
    CueLists(Form),
    /// `/playheadID`; `/playheadId` is the deprecated spelling (still answered, with a warning).
    PlayheadId {
        deprecated: bool,
    },
}

impl Query {
    /// The query that lists cues by this word.
    fn listed(word: &str) -> Option<fn(Form) -> Self> {
        Some(match word {
            "runningCues" => Self::RunningCues,
            "runningOrPausedCues" => Self::RunningOrPausedCues,
            "selectedCues" => Self::SelectedCues,
            "cueLists" => Self::CueLists,
            _ => return None,
        })
    }
}

/// What a query says of each cue it lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// All a cue object holds, with the cues inside it.
    Whole,
    /// That without them (`/shallow`).
    Shallow,
    /// Ids alone, with those of the cues inside it (`/uniqueIDs`).
    Ids,
    /// Ids alone, without them (`/uniqueIDs/shallow`).
    IdsShallow,
}

impl Form {
    fn of(parts: &[&str]) -> Option<Self> {
        Some(match parts {
            [] => Self::Whole,
            ["shallow"] => Self::Shallow,
            ["uniqueIDs"] => Self::Ids,
            ["uniqueIDs", "shallow"] => Self::IdsShallow,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    Connect,
    Updates,
    /// `/listen...` (`on`) and `/ignore...`: the peer is told of these events from now on, or no more.
    Listen {
        on: bool,
        to: Listening,
    },
    UdpReplyPort,
    Version,
    Workspaces,
    /// `/thump`: whether the workspace answers.
    Thump,
    /// `/basePath`: the folder of the show file.
    BasePath,
    /// `/doubleGoWindowRemaining`: the seconds until a GO is taken again.
    GoWindow,
    /// `/currentCueList` and `/currentCueListID`: reads the active list's number or id; `to`, from the
    /// address, or an argument makes another the active one.
    ActiveList {
        by_id: bool,
        to: Option<String>,
    },
    Go,
    /// `/go/{number}`: `/go` with the number as its argument.
    GoNumber(String),
    Stop,
    HardStop,
    Panic,
    /// `/panicInTime {seconds}`: a panic over that long.
    PanicInTime,
    PauseAll,
    ResumeAll,
    /// The workspace's Reset All (QLab's `/workspace/{id}/reset`).
    ResetAll,
    /// `/liveFadePreview`: no argument reads the setting, a flag sets it.
    LiveFadePreview,
    /// `/toggleLiveFadePreview`: no argument flips the setting, a flag sets it.
    ToggleLiveFadePreview,
    /// `/auditionGo` and `/auditionGo/{number}`: `/go` on the audition outputs.
    AuditionGo(Option<String>),
    /// `/alwaysAudition`: no argument reads the switch, a flag or "toggle" sets it.
    AlwaysAudition,
    /// `/auditionMonitors`: the same for the audition windows of every stage.
    AuditionMonitors,
    /// `/alwaysAudition/toggle` flips the switch.
    ToggleAlwaysAudition,
    /// `/auditionMonitors/toggle` flips the windows, and `/toggleAuditionMonitors`, which has a
    /// right of its own.
    ToggleAuditionMonitors {
        own_word: bool,
    },
    /// `/overrides/{switch}Enabled`: no argument reads the switch, a flag sets it.
    Override(OverrideSwitch),
    /// `/overrides/toggle{Switch}`: flips it.
    ToggleOverride(OverrideSwitch),
    Playhead(PlayheadTarget),
    Select(PlayheadTarget),
    Cue {
        cue: CueRef,
        verb: Verb,
    },
    /// `/cue/{list}/playhead/{target}`: the playhead of that list, which need not be the active one.
    ListPlayhead {
        list: CueRef,
        target: PlayheadTarget,
    },
    Query(Query),
    /// An edit of the show, a save or a switch of its mode.
    Show(ShowWord),
    /// Not in the API (answered with an error). Holds the address without any `/workspace/{id}`
    /// prefix.
    Other(String),
    /// Contains pattern characters outside the cue-number part. Not expanded (answered with an
    /// error); holds the address without prefix.
    Pattern(String),
    /// In the API's shape but not something this build does.
    Unsupported(&'static str),
    /// A workspace action's custom address (never what [`parse_address`] gives: the endpoint
    /// puts it in place of an [`Address::Other`] the doc has as a custom address).
    Control(OscControlAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    /// The id from a `/workspace/{id}/...` prefix, as written.
    pub workspace: Option<String>,
    /// The address without any prefix.
    pub path: String,
    pub address: Address,
}

/// The canonical text of an id in addresses and replies: upper-case, as QLab writes them.
pub fn upper(id: impl std::fmt::Display) -> String {
    id.to_string().to_uppercase()
}

/// Reads the address text. `None` if it is not a usable address at all (too long, empty parts).
pub fn parse_address(address: &str) -> Option<Parsed> {
    if address.len() > MAX_ADDRESS_BYTES {
        return None;
    }
    let path = address.strip_prefix('/')?;
    // One trailing slash is tolerated; "//" anywhere else is not.
    let path = path.strip_suffix('/').unwrap_or(path);
    let parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let (workspace, rest) = match parts.as_slice() {
        ["workspace", id, rest @ ..] if !rest.is_empty() => (Some((*id).to_owned()), rest),
        _ => (None, parts.as_slice()),
    };
    if rest.len() > MAX_ADDRESS_PARTS {
        return None;
    }
    let path = format!("/{}", rest.join("/"));
    let address = parse_rest(rest, workspace.is_some(), &path);
    Some(Parsed {
        workspace,
        path,
        address,
    })
}

fn parse_rest(rest: &[&str], prefixed: bool, path: &str) -> Address {
    let other = || Address::Other(path.to_owned());
    if rest.iter().any(|p| has_pattern_chars(p)) {
        // Only the cue-number part of `/cue/{number}/{verb}` is a pattern.
        return match rest {
            ["cue", number, verb @ ..]
                if has_pattern_chars(number) && !verb.iter().any(|p| has_pattern_chars(p)) =>
            {
                match verb_of(verb) {
                    Some(verb) => Address::Cue {
                        cue: CueRef::Pattern((*number).to_owned()),
                        verb,
                    },
                    None => Address::Pattern(path.to_owned()),
                }
            }
            _ => Address::Pattern(path.to_owned()),
        };
    }
    // A longer address is one of the shapes `SHAPES` names, or nothing.
    if let [head, ..] = rest
        && rest.len() > 1
        && !matches!(rest, ["cue" | "cue_id", _, _, ..])
        && !SHAPES.contains(&(*head, rest.len()))
    {
        return other();
    }
    match rest {
        [word] => match WORDS.iter().find(|(w, _)| w == word) {
            // Application-level: not available under `/workspace/{id}`.
            Some((_, address)) if !(prefixed && is_application(address)) => address.clone(),
            _ => other(),
        },
        ["overrides", word] => (OverrideSwitch::ALL.into_iter())
            .find_map(|switch| {
                let (set, toggle) = switch.words();
                if *word == set {
                    Some(Address::Override(switch))
                } else {
                    (*word == toggle).then_some(Address::ToggleOverride(switch))
                }
            })
            .unwrap_or_else(other),
        ["go", number] => Address::GoNumber((*number).to_owned()),
        ["auditionGo", number] => Address::AuditionGo(Some((*number).to_owned())),
        ["alwaysAudition", "toggle"] => Address::ToggleAlwaysAudition,
        ["auditionMonitors", "toggle"] => Address::ToggleAuditionMonitors { own_word: false },
        [word @ ("listen" | "ignore"), events @ ..] => {
            let on = *word == "listen";
            Listening::named(events).map_or_else(other, |to| Address::Listen { on, to })
        }
        ["playhead" | "playbackPosition", target] => Address::Playhead(target_of(target)),
        ["playheadID" | "playbackPositionID", id] => {
            id_target_of(id).map_or(Address::Unsupported(NO_ID), Address::Playhead)
        }
        ["select", target] => Address::Select(selection_of(target)),
        ["select_id", id] => cue_uuid(id).map_or(Address::Unsupported(NO_ID), |id| {
            Address::Select(PlayheadTarget::Id(CueId(id)))
        }),
        ["move", id] => cue_uuid(id).map_or(Address::Unsupported(NO_ID), |id| {
            Address::Show(ShowWord::Move(CueId(id)))
        }),
        ["delete", what] => Address::Show(ShowWord::Delete(match *what {
            "selected" => Doomed::Selected,
            "active" => Doomed::Active,
            number => Doomed::Number(number.to_owned()),
        })),
        ["delete_id", id] => cue_uuid(id).map_or(Address::Unsupported(NO_ID), |id| {
            Address::Show(ShowWord::Delete(Doomed::Id(CueId(id))))
        }),
        ["currentCueListID", id] => Address::ActiveList {
            by_id: true,
            to: Some((*id).to_owned()),
        },
        [query, form @ ..] if let Some(query) = Query::listed(query) => match Form::of(form) {
            Some(form) => Address::Query(query(form)),
            None => other(),
        },
        ["cue", number, verb @ ..] => {
            let cue = match *number {
                "selected" => CueRef::Selected,
                "playhead" => CueRef::Playhead,
                "active" => CueRef::Active,
                number => CueRef::Number(number.to_owned()),
            };
            cue_address(cue, verb).unwrap_or_else(other)
        }
        ["cue_id", id, verb @ ..] => {
            let cue = |id| cue_address(CueRef::Id(CueId(id)), verb);
            match cue_uuid(id) {
                Some(id) => cue(id).unwrap_or_else(other),
                None => cue(Uuid::nil()).map_or_else(other, |_| Address::Unsupported(NO_ID)),
            }
        }
        _ => other(),
    }
}

/// What is asked of `cue` by the rest of its address.
fn cue_address(cue: CueRef, rest: &[&str]) -> Option<Address> {
    if let [head, part] = rest {
        let by_id = match *head {
            "playhead" | "playbackPosition" => Some(false),
            "playheadID" | "playbackPositionID" => Some(true),
            _ => None,
        };
        if let Some(by_id) = by_id {
            return Some(match list_target_of(part, by_id) {
                Some(target) => Address::ListPlayhead { list: cue, target },
                None => Address::Unsupported(NO_ID),
            });
        }
    }
    verb_of(rest).map(|verb| Address::Cue { cue, verb })
}

/// Why an address that names a cue by an id nobody could have is refused.
const NO_ID: &str = "not a cue id";

/// A cue id as QLab writes it: the hyphenated form in upper case (a lower-case one is not found).
pub(super) fn cue_uuid(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text)
        .ok()
        .filter(|uuid| upper(uuid) == text)
}

/// Where one of the words that every playhead takes puts it.
fn step_of(word: &str) -> Option<PlayheadTarget> {
    Some(match word {
        "next" => PlayheadTarget::Next,
        "previous" => PlayheadTarget::Previous,
        "nextSequence" => PlayheadTarget::NextSequence,
        "previousSequence" => PlayheadTarget::PreviousSequence,
        "none" => PlayheadTarget::None,
        _ => return None,
    })
}

/// What `/playhead/{part}` names.
fn target_of(part: &str) -> PlayheadTarget {
    step_of(part).unwrap_or_else(|| match part {
        "active" => PlayheadTarget::Active,
        "selected" => PlayheadTarget::Selected,
        number => PlayheadTarget::Number(number.to_owned()),
    })
}

/// What `/playheadID/{part}` names.
fn id_target_of(part: &str) -> Option<PlayheadTarget> {
    if part == "none" {
        return Some(PlayheadTarget::None);
    }
    cue_uuid(part).map(|id| PlayheadTarget::Id(CueId(id)))
}

/// What `/select/{part}` names: the words it takes are fewer.
fn selection_of(part: &str) -> PlayheadTarget {
    match part {
        "next" => PlayheadTarget::Next,
        "previous" => PlayheadTarget::Previous,
        number => PlayheadTarget::Number(number.to_owned()),
    }
}

/// Where the playhead of one list is put by what follows `playhead` or `playheadID`, in the address or as
/// the argument.
fn list_target_of(part: &str, by_id: bool) -> Option<PlayheadTarget> {
    let named = || {
        if by_id {
            cue_uuid(part).map(|id| PlayheadTarget::Id(CueId(id)))
        } else {
            Some(PlayheadTarget::Number(part.to_owned()))
        }
    };
    step_of(part).or_else(named)
}

/// Why the audition windows are neither shown nor hidden.
const NO_WINDOWS: &str = "there is no video output, so there are no audition windows";

/// The addresses of one word. With [`CUE_VERBS`] and the forms `parse_rest` spells out
/// (`/playhead/...`, `/select/...`, `/cue/...`, `/cue_id/...`), every address OSC answers;
/// the user's OSC reference must list each (a test checks).
pub const WORDS: &[(&str, Address)] = &[
    ("connect", Address::Connect),
    ("updates", Address::Updates),
    (
        "listen",
        Address::Listen {
            on: true,
            to: Listening::ALL,
        },
    ),
    (
        "ignore",
        Address::Listen {
            on: false,
            to: Listening::ALL,
        },
    ),
    ("udpReplyPort", Address::UdpReplyPort),
    ("version", Address::Version),
    ("workspaces", Address::Workspaces),
    ("thump", Address::Thump),
    ("basePath", Address::BasePath),
    ("doubleGoWindowRemaining", Address::GoWindow),
    (
        "currentCueList",
        Address::ActiveList {
            by_id: false,
            to: None,
        },
    ),
    (
        "currentCueListID",
        Address::ActiveList {
            by_id: true,
            to: None,
        },
    ),
    ("go", Address::Go),
    ("stop", Address::Stop),
    ("hardStop", Address::HardStop),
    ("panic", Address::Panic),
    ("panicInTime", Address::PanicInTime),
    ("pause", Address::PauseAll),
    ("resume", Address::ResumeAll),
    ("reset", Address::ResetAll),
    ("new", Address::Show(ShowWord::New)),
    ("renumber", Address::Show(ShowWord::Renumber)),
    ("undo", Address::Show(ShowWord::Undo)),
    ("redo", Address::Show(ShowWord::Redo)),
    ("save", Address::Show(ShowWord::Save)),
    ("showMode", Address::Show(ShowWord::ShowMode)),
    (
        "toggleEditShowMode",
        Address::Show(ShowWord::ToggleShowMode),
    ),
    ("liveFadePreview", Address::LiveFadePreview),
    ("toggleLiveFadePreview", Address::ToggleLiveFadePreview),
    ("auditionGo", Address::AuditionGo(None)),
    ("alwaysAudition", Address::AlwaysAudition),
    ("auditionMonitors", Address::AuditionMonitors),
    (
        "toggleAuditionMonitors",
        Address::ToggleAuditionMonitors { own_word: true },
    ),
    (
        "runningCues",
        Address::Query(Query::RunningCues(Form::Whole)),
    ),
    (
        "runningOrPausedCues",
        Address::Query(Query::RunningOrPausedCues(Form::Whole)),
    ),
    (
        "selectedCues",
        Address::Query(Query::SelectedCues(Form::Whole)),
    ),
    ("cueLists", Address::Query(Query::CueLists(Form::Whole))),
    (
        "playheadID",
        Address::Query(Query::PlayheadId { deprecated: false }),
    ),
    (
        "playheadId",
        Address::Query(Query::PlayheadId { deprecated: true }),
    ),
];

/// The addresses of more than one part, by first part and part count: `/playhead/{target}`, `/move/{id}`,
/// `/select/{target}`, `/cue/{number}/{verb}`, `/cue_id/{id}/{verb}`. `parse_rest` answers no
/// other but a verb of several words, so a new shape is added here, where the reference test sees it.
pub const SHAPES: &[(&str, usize)] = OSC_DICTIONARY_SHAPES;

/// Every verb after `/cue/{number}/` (and `/cue_id/{id}/`, `/cue/selected/` ...), by its name.
pub const CUE_VERBS: &[Verb] = &[
    Verb::Start,
    Verb::Stop,
    Verb::HardStop,
    Verb::Panic,
    Verb::Pause,
    Verb::Resume,
    Verb::Load,
    Verb::Reset,
    Verb::PlaylistNext,
    Verb::PlaylistPrevious,
    Verb::Preview,
    Verb::AuditionGo,
    Verb::AuditionPreview,
    Verb::Field(CueField::Name),
    Verb::Field(CueField::Number),
    Verb::Field(CueField::Notes),
    Verb::Field(CueField::PreWait),
    Verb::Field(CueField::PostWait),
    Verb::Field(CueField::Duration),
    Verb::Field(CueField::Armed),
    Verb::Field(CueField::Flagged),
    Verb::Field(CueField::UniqueId),
    Verb::Field(CueField::IsLoaded),
    Verb::Field(CueField::IsRunning),
    Verb::Field(CueField::IsPaused),
    Verb::Field(CueField::IsBroken),
    Verb::Field(CueField::IsAuditioning),
    Verb::Field(CueField::IsChildAuditioning),
    Verb::Field(CueField::Opacity),
    Verb::Field(CueField::Layer),
    Verb::Field(CueField::FillStage),
    Verb::Field(CueField::FillStyle),
    Verb::Field(CueField::Smooth),
    Verb::Field(CueField::PreserveAspectRatio),
    Verb::Field(CueField::CropTop),
    Verb::Field(CueField::CropBottom),
    Verb::Field(CueField::CropLeft),
    Verb::Field(CueField::CropRight),
    Verb::Field(CueField::PathSmooth),
    Verb::Field(CueField::TargetMode),
    Verb::Field(CueField::PatchTargetId),
    Verb::Field(CueField::CueTargetNumber),
    Verb::Field(CueField::CueTargetId),
    Verb::Field(CueField::FadeType),
    Verb::Field(CueField::FadeFrom),
    Verb::Field(CueField::FadeTo),
    Verb::Field(CueField::FadeNumberType),
    Verb::Field(CueField::Fps),
    Verb::Field(CueField::Rate),
    Verb::Field(CueField::PreservePitch),
    Verb::Field(CueField::CartPosition),
    Verb::Field(CueField::Playhead),
    Verb::Field(CueField::PlayheadId),
    Verb::Field(CueField::CartRows),
    Verb::Field(CueField::CartColumns),
    Verb::Field(CueField::Type),
    Verb::Field(CueField::DisplayName),
    Verb::Field(CueField::DefaultName),
    Verb::Field(CueField::ListName),
    Verb::Field(CueField::ColorName),
    Verb::Field(CueField::LiveColorName),
    Verb::Field(CueField::ContinueMode),
    Verb::Field(CueField::CurrentDuration),
    Verb::Field(CueField::PreWaitElapsed),
    Verb::Field(CueField::PercentPreWaitElapsed),
    Verb::Field(CueField::PostWaitElapsed),
    Verb::Field(CueField::PercentPostWaitElapsed),
    Verb::Field(CueField::ActionElapsed),
    Verb::Field(CueField::PercentActionElapsed),
    Verb::Field(CueField::IsActionRunning),
    Verb::Field(CueField::IsOverridden),
    Verb::Field(CueField::IsTailingOut),
    Verb::Field(CueField::IsNextInPlaylist),
    Verb::Field(CueField::IsCrossfadingOut),
    Verb::Field(CueField::PlaylistCrossfade),
    Verb::Field(CueField::PlaylistCrossfadeDuration),
    Verb::Field(CueField::PlaylistLoop),
    Verb::Field(CueField::PlaylistShuffle),
    Verb::Field(CueField::PlaylistCurrentCue),
    Verb::Field(CueField::PlaylistCurrentCueId),
    Verb::Field(CueField::IsChildFlagged),
    Verb::Field(CueField::HasFileTargets),
    Verb::Field(CueField::HasCueTargets),
    Verb::Field(CueField::AllowsEditingDuration),
    Verb::Field(CueField::FileTarget),
    Verb::Field(CueField::Children),
    Verb::Field(CueField::ChildrenShallow),
    Verb::Field(CueField::ChildIds),
    Verb::Field(CueField::ChildIdsShallow),
    Verb::Field(CueField::ValuesForKeys),
    Verb::Field(CueField::ValuesForKeysWithArguments),
    Verb::Field(CueField::Level(None)),
    Verb::Field(CueField::SliderLevel(None)),
    Verb::Field(CueField::StartTime),
    Verb::Field(CueField::EndTime),
    Verb::Field(CueField::PlayCount),
    Verb::Field(CueField::InfiniteLoop),
    Verb::Field(CueField::Text),
    Verb::Field(CueField::Translation),
    Verb::Field(CueField::TranslationX),
    Verb::Field(CueField::TranslationY),
    Verb::Field(CueField::Scale),
    Verb::Field(CueField::ScaleX),
    Verb::Field(CueField::ScaleY),
    Verb::Field(CueField::Levels),
    Verb::Field(CueField::SliderLevels),
    Verb::Live(CueField::Level(None)),
    Verb::Live(CueField::Levels),
    Verb::Live(CueField::SliderLevel(None)),
    Verb::Live(CueField::SliderLevels),
    Verb::Live(CueField::Rate),
    Verb::Live(CueField::Opacity),
    Verb::Live(CueField::Translation),
    Verb::Live(CueField::TranslationX),
    Verb::Live(CueField::TranslationY),
    Verb::Live(CueField::Scale),
    Verb::Live(CueField::ScaleX),
    Verb::Live(CueField::ScaleY),
];

/// Application-level addresses: answered by the engine, not a workspace, so never under
/// `/workspace/{id}`.
fn is_application(address: &Address) -> bool {
    matches!(
        address,
        Address::Updates | Address::UdpReplyPort | Address::Version | Address::Workspaces
    )
}

/// The field and the way of an address that ends in `/+` or `/-`, or in one of them and how far; `None`:
/// it is no such address.
fn step_verb(parts: &[&str]) -> Option<Verb> {
    let (field, sign, by) = match parts {
        [field @ .., sign @ ("+" | "-")] => (field, sign, None),
        [field @ .., sign @ ("+" | "-"), by] => (field, sign, Some(Amount::read(by))),
        _ => return None,
    };
    match verb_of(field)? {
        // A playhead takes the number of a cue after it, which may be `+`.
        Verb::Field(field) if !field.is_playhead() => Some(Verb::Step {
            field,
            up: *sign == "+",
            by,
            live: false,
        }),
        _ => None,
    }
}

/// The verb of an address whose last part is `/live`, by the parts before it; `None`: they are of nothing
/// that has a value of the moment.
fn live_verb(parts: &[&str]) -> Option<Verb> {
    match verb_of(parts)? {
        Verb::Field(field) if field.is_live() => Some(Verb::Live(field)),
        Verb::Step { field, up, by, .. } if field.is_live() => Some(Verb::Step {
            field,
            up,
            by,
            live: true,
        }),
        _ => None,
    }
}

/// The verb of the address parts after the cue; `None` for none by that name.
fn verb_of(parts: &[&str]) -> Option<Verb> {
    if let [parts @ .., "live"] = parts
        && let Some(live) = live_verb(parts)
    {
        return Some(live);
    }
    if let Some(step) = step_verb(parts) {
        return Some(step);
    }
    let digits = |part: &str| {
        (part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u8>().ok())
            .flatten()
    };
    match parts {
        // The names of before QLab 5.0.4, which it still takes (p. 484).
        ["playlistCrossfade"] => return Some(Verb::Field(CueField::PlaylistCrossfade)),
        ["playlistCrossfadeDuration"] => {
            return Some(Verb::Field(CueField::PlaylistCrossfadeDuration));
        }
        ["playlistLoop"] => return Some(Verb::Field(CueField::PlaylistLoop)),
        ["playlistShuffle"] => return Some(Verb::Field(CueField::PlaylistShuffle)),
        ["level", input, output] => {
            let place = (digits(input)?, digits(output)?);
            return Some(Verb::Field(CueField::Level(Some(place))));
        }
        ["sliderLevel", output] => {
            return Some(Verb::Field(CueField::SliderLevel(Some(digits(output)?))));
        }
        ["playbackPosition"] => return Some(Verb::Field(CueField::Playhead)),
        ["playbackPositionID"] => return Some(Verb::Field(CueField::PlayheadId)),
        [field @ .., "toggle"] => {
            return match verb_of(field)? {
                Verb::Field(field) if field.is_switch() => Some(Verb::Toggle(field)),
                _ => None,
            };
        }
        _ => {}
    }
    let named = |verb: &Verb| verb.name().split('/').eq(parts.iter().copied());
    CUE_VERBS.iter().copied().find(named)
}

/// The right a message needs, judged on its address and argument count alone so that nothing
/// about the show is looked up before the peer is known to be allowed.
/// `None` for `/connect`, `/version`, `/workspaces` and `/updates`, which every peer may send.
///
/// - View: every read, `/thump`, `/udpReplyPort`, `/listen`, `/ignore`, and writing a cue's `notes`.
/// - Edit: writing any other cue property (name, number, pre-wait, post-wait, duration, armed,
///   flagged), `/toggle`, `/+` and `/-` included, `/select`, and what edits, saves or switches the show
///   ([`ShowWord`]).
/// - Control: a value for the moment alone (`/live`), transport (`/go`, `/stop`, `/hardStop`, `/panic`,
///   `/panicInTime`, `/pause`, `/resume`, `/reset`, the cue verbs `start` ... `auditionPreview`), every
///   move of a playhead or to another active list, and an address nothing answers to (a peer without
///   Control is told `denied` for it, as for any transport).
///
/// [`is_allowed`] is what judges a message: one address may be sent with either of two rights.
pub fn required_right(address: &Address, args: &[OscType]) -> Option<OscRight> {
    Some(match address {
        // QLab: `/updates` works at any access level; what an update carries is filtered by the
        // View right when it is sent (`Osc::may_receive_updates`).
        Address::Connect | Address::Version | Address::Workspaces | Address::Updates => {
            return None;
        }
        Address::UdpReplyPort
        | Address::Listen { .. }
        | Address::Query(_)
        | Address::Thump
        | Address::BasePath
        | Address::GoWindow
        | Address::Unsupported(_) => OscRight::View,
        Address::ActiveList { to: None, .. } if args.is_empty() => OscRight::View,
        Address::Select(_) => OscRight::Edit,
        Address::Show(word) if word.is_read(args) => OscRight::View,
        Address::Show(_) => OscRight::Edit,
        // A read is a read; setting it is a Control action (it is a view option, not an edit).
        Address::LiveFadePreview if args.is_empty() => OscRight::View,
        Address::LiveFadePreview | Address::ToggleLiveFadePreview => OscRight::Control,
        // QLab 5's own table: these are Edit's to set.
        Address::AlwaysAudition | Address::AuditionMonitors if args.is_empty() => OscRight::View,
        Address::AlwaysAudition
        | Address::ToggleAlwaysAudition
        | Address::AuditionMonitors
        | Address::ToggleAuditionMonitors { .. } => OscRight::Edit,
        // As live fade preview: a switch of the engine's, not an edit.
        Address::Override(_) if args.is_empty() => OscRight::View,
        Address::Override(_) | Address::ToggleOverride(_) => OscRight::Control,
        Address::Go
        | Address::GoNumber(_)
        | Address::Stop
        | Address::HardStop
        | Address::Panic
        | Address::PanicInTime
        | Address::ActiveList { .. }
        | Address::ListPlayhead { .. }
        | Address::PauseAll
        | Address::ResumeAll
        | Address::ResetAll
        | Address::AuditionGo(_)
        | Address::Playhead(_)
        | Address::Control(_)
        | Address::Other(_)
        | Address::Pattern(_) => OscRight::Control,
        Address::Cue { verb, .. } => match verb {
            // A property without an argument is a read.
            _ if verb.reads(args) => OscRight::View,
            _ if verb.moves_playhead(args) => OscRight::Control,
            _ if verb.is_live() => OscRight::Control,
            // It starts a cue, as `playlist/next` does.
            Verb::Field(CueField::PlaylistCurrentCue | CueField::PlaylistCurrentCueId) => {
                OscRight::Control
            }
            Verb::Field(CueField::Notes)
            | Verb::Step {
                field: CueField::Notes,
                ..
            } => OscRight::View,
            Verb::Field(_) | Verb::Toggle(_) | Verb::Step { .. } => OscRight::Edit,
            _ => OscRight::Control,
        },
    })
}

/// Whether a peer with `rights` may send the message. QLab 5 lets Edit or Control set
/// `/auditionMonitors`, and Edit alone `/toggleAuditionMonitors`. `/select_id` selects, which here
/// moves the playhead, so either right does. A value of the moment is read with View or Control.
pub fn is_allowed(rights: OscRights, address: &Address, args: &[OscType]) -> bool {
    let either = matches!(
        address,
        Address::AuditionMonitors
            | Address::ToggleAuditionMonitors { own_word: false }
            | Address::Select(PlayheadTarget::Id(_))
    ) || matches!(address, Address::Cue { verb, .. } if verb.is_live() && verb.reads(args));
    required_right(address, args)
        .is_none_or(|right| rights.allows(right) || (either && rights.allows(OscRight::Control)))
}

/// Whether a message is heard while the network input it came by is off: a stop of everything (a
/// custom address of a panic is [`OscShow::osc_control`]'s to tell), the switches themselves, and
/// `/connect`, without which a sender whose session has lapsed could do neither.
pub fn heard_with_input_off(address: &Address) -> bool {
    matches!(
        address,
        Address::Stop
            | Address::HardStop
            | Address::Panic
            | Address::PanicInTime
            | Address::Override(_)
            | Address::ToggleOverride(_)
            | Address::Connect
    )
}

/// Reply status strings.
pub const STATUS_OK: &str = "ok";
pub const STATUS_ERROR: &str = "error";
pub const STATUS_DENIED: &str = "denied";

/// What a reply says about where it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// A workspace message: `address` is `/workspace/{id}` + the path, and `workspace_id` is set.
    Workspace,
    /// An application message (`/version`, `/workspaces`, `/updates`): the address as sent, no
    /// `workspace_id`.
    App,
    /// A message for another workspace: the address as sent, and nothing else but the status.
    Bare,
}

/// A reply, before it is made into a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub status: &'static str,
    /// The value; QLab leaves `data` out when there is none (errors, refusals).
    pub data: Option<Value>,
    pub scope: Scope,
    /// The path (under `/workspace/{id}`) the reply is about when it is not the one asked: a
    /// wildcard or `/cue/selected` answers with the cue's own address.
    pub path: Option<String>,
    /// Further keys of the JSON body (`deprecated`, `warning`).
    pub extra: Vec<(&'static str, Value)>,
}

impl Reply {
    fn new(status: &'static str, data: Option<Value>) -> Self {
        Self {
            status,
            data,
            scope: Scope::Workspace,
            path: None,
            extra: Vec::new(),
        }
    }

    pub fn ok(data: Value) -> Self {
        Self::new(STATUS_OK, Some(data))
    }

    /// Done, with nothing to say of it.
    pub fn done() -> Self {
        Self::new(STATUS_OK, None)
    }

    pub fn error() -> Self {
        Self::new(STATUS_ERROR, None)
    }

    /// An error that says why.
    pub fn error_for(why: &str) -> Self {
        let mut reply = Self::error();
        reply.extra.push(("warning", json!(why)));
        reply
    }

    pub fn denied() -> Self {
        Self::new(STATUS_DENIED, None)
    }

    pub fn scoped(mut self, scope: Scope) -> Self {
        self.scope = scope;
        self
    }
}

/// What resolving a message produced: inputs for the engine (QLab sends no reply for actions),
/// replies for the peer, or both (a wildcard over cues some of which refuse).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    pub inputs: Vec<OscInput>,
    pub replies: Vec<Reply>,
    /// Nothing is known by this address (answered with an error reply too).
    pub unknown: bool,
    /// The message matched more than [`MAX_MATCHES`] cues, or its patterns used up their budget:
    /// what was found is used, the rest is not.
    pub capped: bool,
}

impl Resolved {
    fn input(action: TransportAction) -> Self {
        Self {
            inputs: vec![OscInput::Transport(action)],
            ..Self::default()
        }
    }

    fn reply(reply: Reply) -> Self {
        Self {
            replies: vec![reply],
            ..Self::default()
        }
    }

    fn error() -> Self {
        Self::reply(Reply::error())
    }

    /// An error reply that says why, for what QLab 5 does and this cannot.
    fn refused(why: &str) -> Self {
        Self::reply(Reply::error_for(why))
    }
}

/// What the endpoint serves about itself, for `/version` and `/workspaces`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    pub version: String,
    /// The port the OSC sockets listen on.
    pub port: u16,
    /// The UDP port replies go to.
    pub reply_port: u16,
}

/// Answers the application-level queries, which need no passcode. `/workspaces` lists every
/// open doc, in open order.
pub fn app_reply(docs: &[DocShow<'_>], info: &ServerInfo, address: &Address) -> Option<Reply> {
    let reply = match address {
        Address::Version => Reply::ok(json!(info.version)),
        Address::Workspaces => Reply::ok(Value::Array(
            docs.iter()
                .map(|d| {
                    json!({
                        "version": info.version,
                        "displayName": d.show.workspace_name(),
                        "udpReplyPort": info.reply_port,
                        "uniqueID": upper(d.show.workspace_id()),
                        "port": info.port,
                    })
                })
                .collect(),
        )),
        _ => return None,
    };
    Some(reply.scoped(Scope::App))
}

/// The longest list of words `valuesForKeys` takes: room for every word of the dictionary.
pub const MAX_KEYS_BYTES: usize = 8 * 1024;

/// Whether what a read was asked with is short enough to keep while it waits.
fn is_short(args: &[OscType]) -> bool {
    args.len() <= 2
        && args.iter().all(|arg| match arg {
            OscType::String(text) => text.len() <= MAX_KEYS_BYTES,
            arg => number_arg(arg).is_some(),
        })
}

/// What a `valuesForKeys` asks every cue it reaches for.
#[derive(Default)]
struct Keys {
    /// The words a cue may answer to, each once and as it is written; the others are left out, as
    /// QLab does. `None`: the argument is not the JSON it takes.
    fields: Option<Vec<(String, CueField)>>,
    /// All the words sent, those left out too: what one cue counts for against [`MAX_VALUES`].
    asked: usize,
}

/// The words `verb` asks for, none for one that takes no list of words. Read once for a message, not
/// for each cue it reaches: a View peer's long list for 1024 cues held up a GO behind it for seconds.
fn keys_arg(verb: Verb, args: &[OscType]) -> Keys {
    let Verb::Field(field) = verb else {
        return Keys::default();
    };
    if !field.is_values() {
        return Keys::default();
    }
    let Some(keys) = keys_sent(field, args) else {
        return Keys::default();
    };
    let asked = keys.len();
    Keys {
        fields: Some(fields_of(keys)),
        asked,
    }
}

/// Each word sent with its own arguments. `None`: not the JSON it takes.
fn keys_sent(field: CueField, args: &[OscType]) -> Option<Vec<(String, Vec<Value>)>> {
    let [OscType::String(text)] = args else {
        return None;
    };
    if !is_short(args) {
        return None;
    }
    Some(if field == CueField::ValuesForKeys {
        let keys: Vec<String> = serde_json::from_str(text).ok()?;
        keys.into_iter().map(|key| (key, Vec::new())).collect()
    } else {
        let keys: std::collections::BTreeMap<String, Vec<Value>> =
            serde_json::from_str(text).ok()?;
        keys.into_iter().collect()
    })
}

fn fields_of(keys: Vec<(String, Vec<Value>)>) -> Vec<(String, CueField)> {
    let mut fields: Vec<(String, CueField)> = Vec::new();
    for (key, args) in keys {
        let parts: Vec<&str> = key.split('/').collect();
        let Some(Verb::Field(field)) = verb_of(&parts) else {
            continue;
        };
        let args: Vec<OscType> = (args.iter())
            .map(|arg| arg.as_f64().map_or(OscType::Nil, OscType::Double))
            .collect();
        if let Some((field, [])) = field.select(&args)
            && !field.is_values()
            && !fields.iter().any(|(_, known)| *known == field)
        {
            fields.push((key, field));
        }
    }
    fields
}

/// About how long `value` is as text.
fn text_len(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 8,
        Value::String(text) => text.len() + 3,
        Value::Array(items) => 2 + items.iter().map(text_len).sum::<usize>(),
        Value::Object(map) => {
            2 + (map.iter())
                .map(|(key, value)| key.len() + 4 + text_len(value))
                .sum::<usize>()
        }
    }
}

/// Whether answering means reading the whole show or writing out many cues: the queries that
/// give cue objects, and reading a property of every cue a pattern matches or that is running.
/// Such a message only asks: it changes nothing, whatever its arguments.
pub fn is_heavy_query(address: &Address, args: &[OscType]) -> bool {
    match address {
        Address::Query(query) => !matches!(query, Query::PlayheadId { .. }),
        Address::Cue { cue, verb } => {
            // One group can hold the whole show.
            let one_is_heavy = matches!(
                verb,
                Verb::Field(
                    CueField::Children
                        | CueField::ChildrenShallow
                        | CueField::ChildIds
                        | CueField::ChildIdsShallow
                        | CueField::ValuesForKeys
                        | CueField::ValuesForKeysWithArguments
                )
            );
            let many = matches!(cue, CueRef::Pattern(_) | CueRef::Active);
            // What it holds while it waits is bounded: one too long is refused at once.
            (many || one_is_heavy) && verb.reads(args) && is_short(args)
        }
        _ => false,
    }
}

/// Looks cues up and checks arguments for every address except `/connect`, `/updates`,
/// `/udpReplyPort`, `/version` and `/workspaces`, which the session logic owns.
pub fn resolve(
    show: &dyn OscShow,
    parsed: &Parsed,
    args: &[OscType],
    budget: &mut u64,
) -> Resolved {
    let address = &parsed.address;
    if let Address::Show(word) = address {
        if word.is_read(args) {
            return Resolved::reply(Reply::ok(json!(show.show_mode())));
        }
        if let Err(why) = word.wanted(args) {
            return Resolved::refused(why);
        }
    }
    // What no cue takes is told at once, and why, for the cue at the playhead too.
    if let Address::Cue {
        cue: CueRef::Selected | CueRef::Playhead,
        verb: Verb::Step { field, by, .. },
    } = address
        && let Err(why) = step_asked(*field, *by, args)
    {
        return Resolved::refused(why);
    }
    if Here::is(address, args) && (!show.knows_place() || matches!(address, Address::Show(_))) {
        let here = Here {
            address: address.clone(),
            args: args.to_vec(),
        };
        return Resolved {
            inputs: vec![OscInput::Here(Box::new(here))],
            ..Resolved::default()
        };
    }
    match address {
        Address::Connect
        | Address::Updates
        | Address::Listen { .. }
        | Address::UdpReplyPort
        | Address::Version
        | Address::Workspaces => Resolved::error(),
        Address::Unsupported(why) => Resolved::refused(why),
        Address::Pattern(_) | Address::Other(_) => Resolved {
            replies: vec![Reply::error()],
            unknown: true,
            ..Resolved::default()
        },
        Address::Stop => Resolved::input(TransportAction::StopAll),
        Address::HardStop => Resolved::input(TransportAction::HardStopAll),
        Address::Panic => Resolved::input(TransportAction::PANIC),
        Address::PanicInTime => match panic_time(args) {
            Some(over) => Resolved::input(TransportAction::Panic { over: Some(over) }),
            None => Resolved::error(),
        },
        Address::Thump => Resolved::reply(Reply::ok(json!("thump"))),
        Address::BasePath => Resolved::reply(Reply::ok(json!(show.base_path()))),
        Address::GoWindow => Resolved::reply(Reply::ok(json!(show.go_window()))),
        Address::ActiveList { by_id, to } => active_list(show, *by_id, to.as_deref(), args),
        Address::PauseAll => Resolved::input(TransportAction::PauseAll),
        Address::ResumeAll => Resolved::input(TransportAction::ResumeAll),
        Address::ResetAll => Resolved::input(TransportAction::ResetAll),
        Address::Go => go(show, args),
        Address::GoNumber(number) => go(show, &[OscType::String(number.clone())]),
        // Answered by [`override_message`], which needs the engine's state, not the show.
        Address::Override(_) | Address::ToggleOverride(_) => Resolved::error(),
        Address::LiveFadePreview => live_fade_preview(show, args, false),
        Address::ToggleLiveFadePreview => live_fade_preview(show, args, true),
        Address::AuditionGo(number) => audition_go(show, number.as_deref(), args),
        Address::AlwaysAudition => always_audition(show, args, false),
        Address::ToggleAlwaysAudition => always_audition(show, args, true),
        Address::AuditionMonitors => audition_monitors(show, args, false),
        Address::ToggleAuditionMonitors { .. } => audition_monitors(show, args, true),
        Address::Playhead(target) | Address::Select(target) => playhead(show, target),
        Address::Query(query) => query_reply(show, *query),
        // Read or sent on above.
        Address::Show(_) => Resolved::error(),
        Address::ListPlayhead { list, target } => move_list_playhead(show, list, target),
        Address::Cue {
            cue: list @ (CueRef::Number(_) | CueRef::Id(_)),
            verb: verb @ Verb::Field(field),
        } if verb.moves_playhead(args) => {
            let by_id = *field == CueField::PlayheadId;
            let word = match args {
                [arg] if by_id => string_arg(arg),
                [arg] => cue_number_arg(arg),
                _ => None,
            };
            match word.and_then(|word| list_target_of(&word, by_id)) {
                Some(target) => move_list_playhead(show, list, &target),
                None => Resolved::error(),
            }
        }
        Address::Cue { cue, verb } => cue_message(show, cue, *verb, args, budget),
        Address::Control(action) => control(show, *action, budget),
    }
}

/// A custom address's action: what its dictionary address does with no arguments (the
/// custom message's own are ignored).
fn control(show: &dyn OscShow, action: OscControlAction, budget: &mut u64) -> Resolved {
    let selected = |verb, budget: &mut u64| cue_message(show, &CueRef::Selected, verb, &[], budget);
    match action {
        OscControlAction::Go => go(show, &[]),
        OscControlAction::AuditionGo => auditioned(go(show, &[])),
        OscControlAction::AuditionPreview => auditioned(selected(Verb::Preview, budget)),
        OscControlAction::PreviewSelected => selected(Verb::Preview, budget),
        OscControlAction::LoadSelected => selected(Verb::Load, budget),
        OscControlAction::PanicSelected => selected(Verb::Panic, budget),
        OscControlAction::PauseResumeSelected => {
            let cue = show.active_list().and_then(|list| show.playhead(list));
            let is = |field| cue.and_then(|c| show.cue_property(c, field)) == Some(json!(true));
            // As the app's key: a paused cue (or one that broke while paused, which reads
            // broken) resumes, a running one pauses, any other is left as it is.
            if cue.is_none() || is(CueField::IsPaused) || is(CueField::IsBroken) {
                selected(Verb::Resume, budget)
            } else if is(CueField::IsRunning) {
                selected(Verb::Pause, budget)
            } else {
                Resolved::default()
            }
        }
        OscControlAction::PlayheadPrevious => playhead(show, &PlayheadTarget::Previous),
        OscControlAction::PlayheadNext => playhead(show, &PlayheadTarget::Next),
        OscControlAction::PlayheadPreviousSequence => match show.active_list() {
            Some(list) => Resolved::input(TransportAction::PlayheadPreviousSequence { list }),
            None => Resolved::error(),
        },
        OscControlAction::PlayheadNextSequence => match show.active_list() {
            Some(list) => Resolved::input(TransportAction::PlayheadNextSequence { list }),
            None => Resolved::error(),
        },
        OscControlAction::PanicAll => Resolved::input(TransportAction::PANIC),
        OscControlAction::PauseAll => Resolved::input(TransportAction::PauseAll),
        OscControlAction::ResumeAll => Resolved::input(TransportAction::ResumeAll),
        OscControlAction::ResetAll => Resolved::input(TransportAction::ResetAll),
    }
}

/// What a GO or a preview asks for, on the audition outputs; nothing else it might ask for, which
/// would act in the show.
fn auditioned(mut resolved: Resolved) -> Resolved {
    resolved.inputs.retain_mut(|input| match input {
        OscInput::Transport(
            TransportAction::Go { audition, .. }
            | TransportAction::GoFrom { audition, .. }
            | TransportAction::Preview { audition, .. },
        ) => {
            *audition = true;
            true
        }
        _ => false,
    });
    resolved
}

/// `/liveFadePreview` and `/toggleLiveFadePreview`. The new state is worked out from the copy; a
/// message already in flight when the copy is stale can be wrong, which the 100 ms dedupe bounds.
/// Anything but one flag (or none) is an error and sends nothing.
fn live_fade_preview(show: &dyn OscShow, args: &[OscType], toggle: bool) -> Resolved {
    let now = show.live_fade_preview();
    let on = match args {
        [] if toggle => !now,
        [] => return Resolved::reply(Reply::ok(json!(now))),
        [arg] => match flag_arg(arg) {
            Some(on) => on,
            None => return Resolved::error(),
        },
        _ => return Resolved::error(),
    };
    // Setting what is already set sends nothing: the engine would only answer with a no-op.
    if on == now {
        return Resolved::default();
    }
    Resolved {
        inputs: vec![OscInput::Request(Request::SetLiveFadePreview { on })],
        ..Resolved::default()
    }
}

/// What a switch address asks for: `None`, to read it; else the state to set. `Err`: neither.
fn switch_arg(args: &[OscType], now: bool, toggle: bool) -> Result<Option<bool>, ()> {
    match args {
        [] => Ok(toggle.then_some(!now)),
        // The toggle addresses take no argument.
        [OscType::String(word)] if !toggle && word == "toggle" => Ok(Some(!now)),
        [arg] if !toggle => flag_arg(arg).map(Some).ok_or(()),
        _ => Err(()),
    }
}

/// `/alwaysAudition` and its toggle. A set is sent whatever the copy says (the engine ignores one
/// that changes nothing): on and off sent back to back must end off, though the copy still has the
/// state before both. It changes what the app's own GO does; `/go` plays in the show either way.
fn always_audition(show: &dyn OscShow, args: &[OscType], toggle: bool) -> Resolved {
    let now = show.always_audition();
    match switch_arg(args, now, toggle) {
        Ok(None) => Resolved::reply(Reply::ok(json!(now))),
        Ok(Some(on)) => Resolved {
            inputs: vec![OscInput::Request(Request::SetAlwaysAudition { on })],
            ..Resolved::default()
        },
        Err(()) => Resolved::error(),
    }
}

/// `/auditionMonitors` and its toggles: the audition window of every stage.
fn audition_monitors(show: &dyn OscShow, args: &[OscType], toggle: bool) -> Resolved {
    let windows = show.audition_windows();
    let now = windows.unwrap_or(false);
    match switch_arg(args, now, toggle) {
        Ok(None) => Resolved::reply(Reply::ok(json!(now))),
        Ok(Some(_)) if windows.is_none() => Resolved::refused(NO_WINDOWS),
        Ok(Some(open)) => Resolved {
            inputs: vec![OscInput::Request(Request::SetAuditionWindows {
                open,
                every: open,
            })],
            ..Resolved::default()
        },
        Err(()) => Resolved::error(),
    }
}

/// `/auditionGo {number}` and `/auditionGo/{number}`: what `/go` does, on the audition outputs. A
/// number no cue has may be a cue list's, which then GOes (QLab 5).
fn audition_go(show: &dyn OscShow, number: Option<&str>, args: &[OscType]) -> Resolved {
    let given = number.or(match args.first() {
        Some(OscType::String(number)) => Some(number),
        _ => None,
    });
    let Some(number) = given else {
        return auditioned(go(show, &[]));
    };
    if show.cue_by_number(number).is_none()
        && let Some(list) = show.list_by_number(number)
    {
        return audition_list(show, list);
    }
    auditioned(go(show, &[OscType::String(number.to_owned())]))
}

/// An audition GO of the list `list`. A cart has no playhead, so GO means nothing to it.
fn audition_list(show: &dyn OscShow, list: CueListId) -> Resolved {
    if show.cart_grid(list).is_some() {
        return Resolved::error();
    }
    Resolved::input(TransportAction::Go {
        list,
        audition: true,
    })
}

/// The override addresses, against `off`, the engine's switches that are off
/// ([`OverrideSwitch::bit`]). A set is sent even when the switch is as asked (the engine ignores
/// that); a toggle sends the opposite of what it reads, so that the same message reaching several
/// workspaces flips it once.
pub fn override_message(address: &Address, args: &[OscType], off: u16) -> Option<Resolved> {
    let send = |switch, enabled| Resolved {
        inputs: vec![OscInput::Override { switch, enabled }],
        ..Resolved::default()
    };
    Some(match (address, args) {
        (Address::Override(s), []) => Resolved::reply(Reply::ok(json!(off & s.bit() == 0))),
        (Address::Override(s), [arg]) => match flag_arg(arg) {
            Some(enabled) => send(*s, enabled),
            None => Resolved::error(),
        },
        (Address::ToggleOverride(s), []) => send(*s, off & s.bit() != 0),
        (Address::Override(_) | Address::ToggleOverride(_), _) => Resolved::error(),
        _ => return None,
    })
}

/// `/go`: the active list's playhead cue; with a string argument, from the cue with that number
/// (QLab: the playhead moves there first; one `go_from` input). Other argument types are ignored.
fn go(show: &dyn OscShow, args: &[OscType]) -> Resolved {
    let Some(OscType::String(number)) = args.first() else {
        return match show.active_list() {
            Some(list) => Resolved::input(TransportAction::Go {
                list,
                audition: false,
            }),
            None => Resolved::error(),
        };
    };
    // Nothing is started unless the playhead can go to the cue: a GO from the wrong cue in a
    // live show is worse than none.
    let found = show
        .cue_by_number(number)
        .and_then(|cue| show.top_level_list(cue).map(|list| (cue, list)));
    let Some((cue, list)) = found else {
        return Resolved::error();
    };
    // One input: if the copy is stale and the cue is gone, the engine starts nothing.
    Resolved::input(TransportAction::GoFrom {
        list,
        cue,
        audition: false,
    })
}

/// The seconds of a `/panicInTime`. `None`: it is not one number from 0 to the longest a panic
/// fades, and stops nothing.
pub fn panic_time(args: &[OscType]) -> Option<f64> {
    let [arg] = args else { return None };
    number_arg(arg).filter(|over| (0.0..=MAX_PANIC_DURATION).contains(over))
}

/// The playhead of the active list, or of the list of the cue `target` names, which then is the
/// active one.
fn playhead(show: &dyn OscShow, target: &PlayheadTarget) -> Resolved {
    let action = match target {
        PlayheadTarget::Number(number) => {
            // Any list: a cue in another list takes that list's playhead (QLab switches the
            // displayed list to it).
            let list = show
                .cue_by_number(number)
                .and_then(|cue| show.top_level_list(cue));
            let Some(list) = list else {
                return Resolved::error();
            };
            TransportAction::SetPlayheadByNumber {
                list,
                number: number.clone(),
            }
        }
        PlayheadTarget::Id(id) => {
            let Some(list) = show.top_level_list(*id) else {
                return Resolved::error();
            };
            TransportAction::SetPlayhead {
                list,
                cue: Some(*id),
            }
        }
        PlayheadTarget::Selected => return Resolved::default(),
        step => {
            let action = (show.active_list()).and_then(|list| step_action(show, list, step));
            let Some(action) = action else {
                return Resolved::error();
            };
            action
        }
    };
    Resolved::input(action)
}

/// The playhead of `list` put where `step`, which names no cue, says. `None`: there is no such place.
fn step_action(
    show: &dyn OscShow,
    list: CueListId,
    step: &PlayheadTarget,
) -> Option<TransportAction> {
    Some(match step {
        PlayheadTarget::Next => TransportAction::PlayheadNext { list },
        PlayheadTarget::Previous => TransportAction::PlayheadPrevious { list },
        PlayheadTarget::NextSequence => TransportAction::PlayheadNextSequence { list },
        PlayheadTarget::PreviousSequence => TransportAction::PlayheadPreviousSequence { list },
        PlayheadTarget::None => TransportAction::SetPlayhead { list, cue: None },
        PlayheadTarget::Active => TransportAction::SetPlayhead {
            list,
            cue: Some(show.first_active(list)?),
        },
        PlayheadTarget::Selected | PlayheadTarget::Number(_) | PlayheadTarget::Id(_) => {
            return None;
        }
    })
}

/// The cue list `list` names. `None`: nothing is called so, or a cue or cart, which has no playhead.
fn list_of(show: &dyn OscShow, list: &CueRef) -> Option<CueListId> {
    let list = match list {
        CueRef::Id(id) => Some(CueListId(id.0)).filter(|list| show.list_name(*list).is_some()),
        // A cue first, as everywhere.
        CueRef::Number(number) if show.cue_by_number(number).is_none() => {
            show.list_by_number(number)
        }
        _ => None,
    }?;
    show.cart_grid(list).is_none().then_some(list)
}

/// `/cue/{list}/playhead`: that list's playhead, on a cue of its own.
fn move_list_playhead(show: &dyn OscShow, list: &CueRef, target: &PlayheadTarget) -> Resolved {
    let Some(list) = list_of(show, list) else {
        return Resolved::error();
    };
    let cue = match target {
        PlayheadTarget::Number(number) => show.cue_by_number(number),
        PlayheadTarget::Id(id) => Some(*id),
        step => return step_action(show, list, step).map_or_else(Resolved::error, Resolved::input),
    };
    match cue.filter(|cue| show.top_level_list(*cue) == Some(list)) {
        Some(cue) => Resolved::input(TransportAction::SetPlayhead {
            list,
            cue: Some(cue),
        }),
        None => Resolved::error(),
    }
}

/// `/currentCueList` and `/currentCueListID`: the active list, or another made it. Its playhead stays;
/// a cart is never the active list.
fn active_list(show: &dyn OscShow, by_id: bool, to: Option<&str>, args: &[OscType]) -> Resolved {
    let named = match (to, args) {
        (None, []) => {
            return match show.active_list() {
                Some(list) if by_id => Resolved::reply(Reply::ok(json!(upper(list.0)))),
                Some(list) => {
                    Resolved::reply(Reply::ok(json!(show.list_number(list).unwrap_or_default())))
                }
                None => Resolved::error(),
            };
        }
        (Some(to), []) => Some(to.to_owned()),
        (None, [arg]) if by_id => string_arg(arg),
        (None, [arg]) => cue_number_arg(arg),
        _ => None,
    };
    let list = named.and_then(|name| {
        if by_id {
            list_of(show, &CueRef::Id(CueId(cue_uuid(&name)?)))
        } else {
            show.list_by_number(&name)
        }
    });
    match list.filter(|list| show.cart_grid(*list).is_none()) {
        Some(list) => Resolved {
            inputs: vec![OscInput::ActiveList(list)],
            ..Resolved::default()
        },
        None => Resolved::error(),
    }
}

fn query_reply(show: &dyn OscShow, query: Query) -> Resolved {
    let objects = |ids: Vec<CueId>, form| {
        Reply::ok(Value::Array(
            ids.into_iter()
                .filter_map(|id| show.cue_object(id, form))
                .collect(),
        ))
    };
    let playhead = || {
        show.active_list()
            .and_then(|list| show.playhead(list))
            .filter(|cue| show.cue_exists(*cue))
    };
    Resolved::reply(match query {
        Query::RunningCues(form) => objects(show.running_cues(false), form),
        Query::RunningOrPausedCues(form) => objects(show.running_cues(true), form),
        Query::SelectedCues(form) => objects(playhead().into_iter().collect(), form),
        Query::CueLists(form) => Reply::ok(show.cue_lists_object(form)),
        Query::PlayheadId { deprecated } => {
            let id = playhead().map_or_else(|| "none".to_owned(), upper);
            let mut reply = Reply::ok(json!(id));
            if deprecated {
                reply.path = Some("/playheadID".to_owned());
                reply.extra = vec![
                    ("deprecated", json!(true)),
                    (
                        "warning",
                        json!("/playheadId is deprecated; use /playheadID (capital D)"),
                    ),
                ];
            }
            reply
        }
    })
}

/// `/cue/...` and `/cue_id/...`: one cue, a pattern's cues, or the playhead / running cues.
fn cue_message(
    show: &dyn OscShow,
    cue: &CueRef,
    verb: Verb,
    args: &[OscType],
    budget: &mut u64,
) -> Resolved {
    let mut out = Resolved::default();
    // The pseudo-cues take reads, writes and actions alike (measured in QLab 5.6.5).
    let targets: Vec<Target> = match cue {
        // A cue list (a cart above all) is named by its id as a cue is.
        CueRef::Id(id) if !show.cue_exists(*id) => show
            .list_name(CueListId(id.0))
            .map(|_| Target::List(CueListId(id.0)))
            .into_iter()
            .collect(),
        CueRef::Id(id) => vec![Target::Cue(*id)],
        // A cue first, then a list: QLab names a cart's grid by the cart's number.
        CueRef::Number(number) => show
            .cue_by_number(number)
            .map(Target::Cue)
            .or_else(|| show.list_by_number(number).map(Target::List))
            .into_iter()
            .collect(),
        CueRef::Selected | CueRef::Playhead => show
            .active_list()
            .and_then(|list| show.playhead(list))
            .filter(|cue| show.cue_exists(*cue))
            .map(Target::Cue)
            .into_iter()
            .collect(),
        CueRef::Active => {
            let running = show.running_cues(false);
            out.capped = running.len() > MAX_MATCHES;
            running
                .into_iter()
                .take(MAX_MATCHES)
                .map(Target::Cue)
                .collect()
        }
        CueRef::Pattern(pattern) => match CuePattern::compile_within(pattern, budget) {
            Ok(pattern) => matching(show, &pattern, budget, &mut out),
            Err(PatternError::Budget) => {
                out.capped = true;
                Vec::new()
            }
            Err(_) => Vec::new(),
        },
    };
    if targets.is_empty() {
        // QLab: an error for an address that reaches nothing (the address as asked).
        out.replies.push(Reply::error());
        return out;
    }
    // Replies about a cue found by pattern or as "the playhead" name that cue, as QLab's do.
    let rewrite = !matches!(cue, CueRef::Number(_) | CueRef::Id(_));
    let (mut written, mut values) = (0, 0);
    let keys = keys_arg(verb, args);
    for target in targets {
        // Past what one call sends, a further answer would be built only to be thrown away.
        if written > super::MAX_REPLY_BYTES_PER_CALL || values > MAX_VALUES {
            out.capped = true;
            break;
        }
        let before = out.replies.len();
        let sent = out.inputs.len();
        match target {
            Target::Cue(id) => cue_verb(show, id, verb, args, &keys, &mut out),
            Target::List(list) => {
                // Named by its id or number, a list also starts and answers for its own settings,
                // and is told when it has nothing to say; one a pattern reached is skipped, so
                // `/cue/*/start` does not start lists.
                let named = matches!(cue, CueRef::Id(_) | CueRef::Number(_));
                if named {
                    named_list_verb(show, list, verb, args, &keys, &mut out);
                }
                let quiet =
                    |out: &Resolved| out.replies.len() == before && out.inputs.len() == sent;
                if quiet(&out) {
                    list_verb(show, list, verb, args, &mut out);
                }
                if named && quiet(&out) {
                    out.replies.push(Reply::error());
                }
            }
        }
        if rewrite {
            let path = target_path(show, target, verb);
            for reply in out.replies.iter_mut().skip(before) {
                if reply.path.is_none() {
                    reply.path = Some(path.clone());
                }
            }
        }
        // A word nobody answers to has been looked up all the same.
        values += keys.asked;
        for data in (out.replies.iter().skip(before)).filter_map(|reply| reply.data.as_ref()) {
            written += text_len(data);
        }
    }
    out
}

/// The targets whose number matches, in workspace order, at most [`MAX_MATCHES`].
fn matching(
    show: &dyn OscShow,
    pattern: &CuePattern,
    budget: &mut u64,
    out: &mut Resolved,
) -> Vec<Target> {
    let mut found = Vec::new();
    show.visit_targets(
        &mut |target, number| match pattern.is_match(number, budget) {
            Ok(true) if found.len() >= MAX_MATCHES => {
                out.capped = true;
                ControlFlow::Break(())
            }
            Ok(true) => {
                found.push(target);
                ControlFlow::Continue(())
            }
            Ok(false) => ControlFlow::Continue(()),
            Err(_) => {
                out.capped = true;
                ControlFlow::Break(())
            }
        },
    );
    found
}

/// The path QLab puts in the reply about a cue or list found indirectly: its number, or its id
/// when it has none.
fn target_path(show: &dyn OscShow, target: Target, verb: Verb) -> String {
    let verb = verb.name();
    match target {
        Target::List(list) => match show.list_number(list) {
            Some(number) if !number.is_empty() => format!("/cue/{number}/{verb}"),
            _ => format!("/cue_id/{}/{verb}", upper(list.0)),
        },
        Target::Cue(id) => match show.cue_property(id, CueField::Number) {
            Some(Value::String(number)) if !number.is_empty() => format!("/cue/{number}/{verb}"),
            _ => format!("/cue_id/{}/{verb}", upper(id)),
        },
    }
}

/// The path the answer of the control loop to `input` is given under, where `asked` named its cue
/// indirectly: that cue's, as for an answer given at once.
pub(super) fn own_path(show: &dyn OscShow, asked: &Address, input: &OscInput) -> Option<String> {
    let (Address::Cue { cue: by, verb }, OscInput::Here(here)) = (asked, input) else {
        return None;
    };
    match &here.address {
        Address::Cue {
            cue: CueRef::Id(cue),
            ..
        } if here.asks_live() && !matches!(by, CueRef::Number(_) | CueRef::Id(_)) => {
            Some(target_path(show, Target::Cue(*cue), *verb))
        }
        _ => None,
    }
}

/// A cue list answers for its name and number only, and a cart for its grid too; any other verb
/// skips it, so `/cue/*/start` does not start lists and `/cue/*/armed` is not full of errors.
fn list_verb(
    show: &dyn OscShow,
    list: CueListId,
    verb: Verb,
    args: &[OscType],
    out: &mut Resolved,
) {
    if !args.is_empty() {
        return;
    }
    match verb {
        Verb::Field(CueField::Name) => {
            if let Some(name) = show.list_name(list) {
                out.replies.push(Reply::ok(json!(name)));
            }
        }
        Verb::Field(CueField::Number) => {
            let number = show.list_number(list).unwrap_or_default();
            out.replies.push(Reply::ok(json!(number)));
        }
        Verb::Field(CueField::UniqueId) => out.replies.push(Reply::ok(json!(upper(list.0)))),
        Verb::Field(CueField::CartRows) => {
            if let Some(grid) = show.cart_grid(list) {
                out.replies.push(Reply::ok(json!(grid.rows)));
            }
        }
        Verb::Field(CueField::CartColumns) => {
            if let Some(grid) = show.cart_grid(list) {
                out.replies.push(Reply::ok(json!(grid.columns)));
            }
        }
        Verb::Field(field) if field.is_playhead() => {
            out.replies
                .extend(show.list_property(list, field).map(Reply::ok));
        }
        Verb::Field(CueField::IsChildAuditioning) => {
            let on = show.list_auditions(list);
            out.replies.push(Reply::ok(json!(on)));
        }
        _ => {}
    }
}

/// What a cue list or cart named by its own number or id does besides answering for its name
/// and number: `start` starts it as its triggers do (QLab 5 manual p. 134), and its notes, armed
/// state and flag are read and written as a cue's.
fn named_list_verb(
    show: &dyn OscShow,
    list: CueListId,
    verb: Verb,
    args: &[OscType],
    keys: &Keys,
    out: &mut Resolved,
) {
    if let Some(field @ (CueField::Armed | CueField::Flagged)) = toggled(verb, args) {
        if !show.knows_place() {
            out.inputs.push(toggle_here(CueId(list.0), field));
        } else if let Some(on) = show.list_property(list, field).and_then(|v| v.as_bool()) {
            let property = if field == CueField::Armed {
                CueProperty::Armed { value: !on }
            } else {
                CueProperty::Flagged { value: !on }
            };
            let command = Command::SetCueListProperty { id: list, property };
            out.inputs.push(OscInput::Command(Box::new(command)));
        }
        return;
    }
    match (verb, args) {
        (Verb::Start, []) => {
            let action = TransportAction::StartList { list };
            out.inputs.push(OscInput::Transport(action));
        }
        (Verb::AuditionGo, []) => out.inputs.extend(audition_list(show, list).inputs),
        (Verb::Field(field), _) if field.is_values() => {
            let Some(fields) = &keys.fields else {
                return out.replies.push(Reply::error());
            };
            let value = |(name, field): &(String, CueField)| {
                let mut answer = Resolved::default();
                let read = Verb::Field(*field);
                named_list_verb(show, list, read, &[], &Keys::default(), &mut answer);
                if answer.replies.is_empty() {
                    list_verb(show, list, read, &[], &mut answer);
                }
                let value = answer.replies.pop()?.data?;
                Some((name.clone(), value))
            };
            let values: Map<String, Value> = fields.iter().filter_map(value).collect();
            out.replies.push(Reply::ok(Value::Object(values)));
        }
        (Verb::Field(field), []) => {
            if let Some(value) = show.list_property(list, field) {
                out.replies.push(Reply::ok(value));
            }
        }
        (
            Verb::Field(
                field @ (CueField::Notes
                | CueField::Armed
                | CueField::Flagged
                | CueField::ColorName),
            ),
            _,
        ) => {
            // Read as a cue's; only what the value is set on differs.
            if let Some(Command::SetCueProperty { property, .. }) =
                set_field(CueId(list.0), field, args)
            {
                let command = Command::SetCueListProperty { id: list, property };
                out.inputs.push(OscInput::Command(Box::new(command)));
            }
        }
        _ => {}
    }
}

fn cue_verb(
    show: &dyn OscShow,
    cue: CueId,
    verb: Verb,
    args: &[OscType],
    keys: &Keys,
    out: &mut Resolved,
) {
    let transport = |out: &mut Resolved, action| {
        out.inputs.push(OscInput::Transport(action));
    };
    let bad = |out: &mut Resolved| out.replies.push(Reply::error());
    let has_args = !args.is_empty();
    if let Some(field) = toggled(verb, args) {
        let on = (show.cue_property(cue, field).and_then(|v| v.as_bool()))
            .filter(|_| show.writable(cue, field));
        return match on {
            Some(_) if !show.knows_place() => out.inputs.push(toggle_here(cue, field)),
            Some(on) => {
                let set = [OscType::Bool(!on)];
                cue_verb(show, cue, Verb::Field(field), &set, keys, out);
            }
            None => bad(out),
        };
    }
    match verb {
        Verb::Toggle(_) => bad(out),
        Verb::Live(field) => live(show, cue, field, args, out),
        Verb::Step {
            field,
            up,
            by,
            live,
        } => match step_asked(field, by, args) {
            Ok(asked) if live => live_step(show, cue, asked, up, out),
            Ok(asked) => step(show, cue, asked, up, keys, out),
            Err(why) => out.replies.push(Reply::error_for(why)),
        },
        Verb::Start
        | Verb::Stop
        | Verb::HardStop
        | Verb::Panic
        | Verb::Pause
        | Verb::Resume
        | Verb::Reset
        | Verb::Preview
        | Verb::AuditionGo
        | Verb::AuditionPreview
        | Verb::PlaylistNext
        | Verb::PlaylistPrevious
            if has_args =>
        {
            bad(out);
        }
        Verb::Start => transport(
            out,
            TransportAction::Start {
                cue,
                audition: false,
            },
        ),
        Verb::Stop => transport(
            out,
            TransportAction::Stop {
                cue,
                fade_out: None,
            },
        ),
        Verb::HardStop => transport(out, TransportAction::HardStop { cue }),
        Verb::Panic => transport(out, TransportAction::PanicCue { cue }),
        Verb::Pause => transport(out, TransportAction::Pause { cue }),
        Verb::Resume => transport(out, TransportAction::Resume { cue }),
        Verb::Reset => transport(out, TransportAction::Reset { cue }),
        Verb::PlaylistNext | Verb::PlaylistPrevious
            if !show.writable(cue, CueField::PlaylistCrossfade) =>
        {
            bad(out);
        }
        Verb::PlaylistNext => transport(out, TransportAction::PlaylistNext { cue }),
        Verb::PlaylistPrevious => transport(out, TransportAction::PlaylistPrevious { cue }),
        Verb::Preview => transport(
            out,
            TransportAction::Preview {
                cue,
                audition: false,
            },
        ),
        Verb::AuditionPreview => transport(
            out,
            TransportAction::Preview {
                cue,
                audition: true,
            },
        ),
        // The playhead goes to the cue, as QLab's GO of one cue has it. One no playhead rests on
        // (in a group or a cart) is auditioned where it is.
        Verb::AuditionGo => {
            let list = (show.top_level_list(cue)).filter(|list| show.cart_grid(*list).is_none());
            let audition = true;
            transport(
                out,
                match list {
                    Some(list) => TransportAction::GoFrom {
                        list,
                        cue,
                        audition,
                    },
                    None => TransportAction::Start { cue, audition },
                },
            );
        }
        Verb::Load => match args {
            [] => transport(out, TransportAction::Load { cue, at: 0.0 }),
            [one] => match number_arg(one).filter(|t| *t >= 0.0) {
                Some(at) => transport(out, TransportAction::Load { cue, at }),
                None => bad(out),
            },
            _ => bad(out),
        },
        Verb::Field(field) if field.is_values() => {
            match (keys.fields.as_ref()).and_then(|keys| show.cue_properties(cue, keys)) {
                Some(values) => out.replies.push(Reply::ok(Value::Object(values))),
                None => bad(out),
            }
        }
        Verb::Field(field) => {
            let Some((field, args)) = field.select(args) else {
                return bad(out);
            };
            if args.is_empty() {
                match show.cue_property(cue, field) {
                    Some(value) => out.replies.push(Reply::ok(value)),
                    None => bad(out),
                }
                return;
            }
            if let CueField::PlaylistCurrentCue | CueField::PlaylistCurrentCueId = field {
                return match playlist_child(show, cue, field, args) {
                    Some(child) => transport(out, TransportAction::PlaylistGo { cue, child }),
                    None => bad(out),
                };
            }
            if let CueField::Level(_)
            | CueField::SliderLevel(_)
            | CueField::InfiniteLoop
            | CueField::PlaylistCrossfade
            | CueField::PlaylistCrossfadeDuration
            | CueField::PlaylistLoop
            | CueField::PlaylistShuffle = field
            {
                return match set_worked_out(show, cue, field, args) {
                    Some(input) => out.inputs.push(input),
                    None => bad(out),
                };
            }
            let command = match field {
                CueField::CueTargetNumber | CueField::CueTargetId => {
                    set_target(show, cue, field, args)
                }
                CueField::FileTarget => {
                    set_file(show, cue, args).filter(|_| show.writable(cue, field))
                }
                _ => set_field(cue, field, args).filter(|_| show.writable(cue, field)),
            };
            match command {
                Some(_) if !show.writes_take_effect(cue, field) => {}
                Some(command) => out.inputs.push(OscInput::Command(Box::new(command))),
                None => bad(out),
            }
        }
    }
}

/// The switch a message flips: `/toggle` after it, or `toggle` as its argument.
fn toggled(verb: Verb, args: &[OscType]) -> Option<CueField> {
    match (verb, args) {
        (Verb::Toggle(field), []) => Some(field),
        (Verb::Field(field), [OscType::String(word)]) if field.is_switch() && word == "toggle" => {
            Some(field)
        }
        _ => None,
    }
}

/// The same for the control loop, which knows how the switch stands: two sent back to back must not
/// both go by the copy, which may be behind.
fn toggle_here(cue: CueId, field: CueField) -> OscInput {
    cue_here(cue, Verb::Toggle(field), Vec::new())
}

/// `verb` of `cue` for the control loop to work out in its turn.
fn cue_here(cue: CueId, verb: Verb, args: Vec<OscType>) -> OscInput {
    let address = Address::Cue {
        cue: CueRef::Id(cue),
        verb,
    };
    OscInput::Here(Box::new(Here { address, args }))
}

/// Why a step is refused whatever cue it is for.
const NO_STEP: &str = "only a number, a time, a level or a list of choices takes a step";
const STEP_ONE_SIDE: &str = "a step is for x or y alone";
const BAD_STEP: &str = "a step is one finite number, after the + or - or as the argument";

/// The field a step is for and how far it goes, or why it is refused: judged on the message alone.
fn step_asked(
    field: CueField,
    by: Option<Amount>,
    args: &[OscType],
) -> Result<(CueField, f64), &'static str> {
    if matches!(field, CueField::Translation | CueField::Scale) {
        return Err(STEP_ONE_SIDE);
    }
    if !field.takes_steps() {
        return Err(NO_STEP);
    }
    let (field, rest) = field.select(args).ok_or(BAD_STEP)?;
    let by = match (by, rest) {
        (Some(by), []) => Some(by.get()),
        (None, [arg]) => step_arg(arg),
        _ => None,
    };
    let by = by.filter(|by| by.is_finite()).ok_or(BAD_STEP)?;
    Ok((field, by))
}

/// The length of a step. One sent as a 32-bit float is the decimal number it was typed as: 0.1, not the
/// 0.10000000149 it widens to, or many steps would creep.
fn step_arg(arg: &OscType) -> Option<f64> {
    match arg {
        OscType::Float(by) => by.to_string().parse().ok(),
        arg => number_arg(arg),
    }
}

/// Moves `field` of `cue`: the plain write of what it comes to, with all that one checks. The control loop
/// works that out, from the value as the message before it left it.
fn step(
    show: &dyn OscShow,
    cue: CueId,
    (field, by): (CueField, f64),
    up: bool,
    keys: &Keys,
    out: &mut Resolved,
) {
    if !show.writable(cue, field) {
        return out.replies.push(Reply::error());
    }
    if !show.knows_place() {
        let by = Some(Amount::of(by));
        let verb = Verb::Step {
            field,
            up,
            by,
            live: false,
        };
        return out.inputs.push(cue_here(cue, verb, Vec::new()));
    }
    let to = show.stepped(cue, field, if up { by } else { -by });
    let arg = to.map(|to| match field.choices() {
        Some(_) => OscType::Int(to as i32),
        None => OscType::Double(to),
    });
    // A plain write puts a rate out of range at the end of it; a step there is refused as any other.
    let arg = arg.filter(|arg| field != CueField::Rate || rate_arg(arg) == to);
    match arg {
        Some(arg) => cue_verb(show, cue, Verb::Field(field), &[arg], keys, out),
        None => out.replies.push(Reply::error()),
    }
}

/// Reads or sets `field` of `cue` for the moment. The OSC side's copy does not have what is heard, so the
/// control loop does both.
fn live(show: &dyn OscShow, cue: CueId, field: CueField, args: &[OscType], out: &mut Resolved) {
    let known = (field.select(args)).and_then(|(field, args)| {
        let now = show.live_value(cue, field)?;
        Some((field, args, now))
    });
    let input = match known {
        Some((_, [], now)) if show.knows_place() => return out.replies.push(Reply::ok(now)),
        Some((field, [], _)) => Some(cue_here(cue, Verb::Live(field), Vec::new())),
        Some((field, args, _)) => live_values(field, args).map(|values| {
            if show.knows_place() {
                OscInput::Live { cue, values }
            } else {
                cue_here(cue, Verb::Live(field), args.to_vec())
            }
        }),
        None => None,
    };
    match input {
        Some(input) => out.inputs.push(input),
        None => out.replies.push(Reply::error()),
    }
}

/// What a live write of `field` sets. Any finite number does: one past a limit goes to it. A rate is one of
/// those a saved one may be written as.
fn live_values(field: CueField, args: &[OscType]) -> Option<Vec<(LevelParam, f64)>> {
    let params = super::writes::live_params(field)?;
    if args.len() != params.len() {
        return None;
    }
    let value = |(param, arg): (LevelParam, &OscType)| {
        let silence = if param.is_gain() {
            level_arg(arg)
        } else {
            None
        };
        let value = silence.or_else(|| match param {
            LevelParam::Rate => rate_arg(arg),
            _ => number_arg(arg),
        })?;
        Some((param, value))
    };
    params.into_iter().zip(args).map(value).collect()
}

/// Moves `field` of `cue` for the moment, from what it is then. A limit holds it.
fn live_step(
    show: &dyn OscShow,
    cue: CueId,
    (field, by): (CueField, f64),
    up: bool,
    out: &mut Resolved,
) {
    if show.live_value(cue, field).is_none() {
        return out.replies.push(Reply::error());
    }
    if !show.knows_place() {
        let by = Some(Amount::of(by));
        let verb = Verb::Step {
            field,
            up,
            by,
            live: true,
        };
        return out.inputs.push(cue_here(cue, verb, Vec::new()));
    }
    let to = show.live_stepped(cue, field, if up { by } else { -by });
    match to.and_then(|to| live_values(field, &[OscType::Double(to)])) {
        Some(values) => out.inputs.push(OscInput::Live { cue, values }),
        None => out.replies.push(Reply::error()),
    }
}

/// A write of what hangs on the rest of the cue. On the OSC side, whose copy may be behind, it goes on as it was
/// asked, so that two sent back to back each find what the one before it left.
fn set_worked_out(
    show: &dyn OscShow,
    cue: CueId,
    field: CueField,
    args: &[OscType],
) -> Option<OscInput> {
    let [arg] = args else { return None };
    let to = match field {
        CueField::InfiniteLoop
        | CueField::PlaylistCrossfade
        | CueField::PlaylistLoop
        | CueField::PlaylistShuffle => Setting::On(flag_arg(arg)?),
        CueField::PlaylistCrossfadeDuration => Setting::Seconds(time_arg(arg)?),
        _ => Setting::Db(level_arg(arg)?),
    };
    let property = show.worked_out(cue, field, to)?;
    if show.knows_place() {
        let command = Command::SetCueProperty { id: cue, property };
        return Some(OscInput::Command(Box::new(command)));
    }
    Some(cue_here(cue, Verb::Field(field), args.to_vec()))
}

/// The child of the playlist `cue` that a write of its current cue names, by number or id.
fn playlist_child(
    show: &dyn OscShow,
    cue: CueId,
    field: CueField,
    args: &[OscType],
) -> Option<CueId> {
    let [arg] = args else { return None };
    let text = match field {
        CueField::PlaylistCurrentCueId => string_arg(arg)?,
        _ => cue_number_arg(arg)?,
    };
    show.playlist_child(cue, field, &text)
}

/// The longest path of a file taken.
const MAX_FILE_PATH_BYTES: usize = 4096;

/// A file for the cue: a whole path, one in the home folder of this computer (`~/`), or one from the show's
/// folder; empty or `none` for no file. Never one on another computer by its network name: asking for it
/// would show that computer who is signed in here.
fn set_file(show: &dyn OscShow, cue: CueId, args: &[OscType]) -> Option<Command> {
    let [arg] = args else { return None };
    let path = string_arg(arg)?;
    let command = |value| Command::SetCueProperty {
        id: cue,
        property: CueProperty::Media { value },
    };
    if path.is_empty() || path == "none" {
        return Some(command(None));
    }
    if path.len() > MAX_FILE_PATH_BYTES || path.chars().any(char::is_control) {
        return None;
    }
    let path = match path.strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", dirs::home_dir()?.to_string_lossy()),
        None => path,
    };
    let portable = openlab_core::to_portable(&path, openlab_core::PathStyle::host());
    if portable.starts_with("//") || path.starts_with(r"\\") {
        return None;
    }
    if !openlab_core::is_absolute(&portable) && !show.has_folder() {
        return None;
    }
    Some(command(Some(MediaRef::new(portable))))
}

/// A cue target typed as a number (text, or a number as a cue number is) or as an id.
fn set_target(
    show: &dyn OscShow,
    cue: CueId,
    field: CueField,
    args: &[OscType],
) -> Option<Command> {
    let [arg] = args else { return None };
    let text = match field {
        CueField::CueTargetNumber => cue_number_arg(arg)?,
        _ => string_arg(arg)?,
    };
    Some(Command::SetCueProperty {
        id: cue,
        property: CueProperty::Target {
            value: show.new_target(cue, field, &text)?,
        },
    })
}

fn set_field(cue: CueId, field: CueField, args: &[OscType]) -> Option<Command> {
    let set = |property| Command::SetCueProperty { id: cue, property };
    // The parts of a position or size given; the engine leaves the other as it is, as with a crop's edges.
    let pair = |key: &str, parts: &[(&str, &OscType)], most: f64| -> Option<Command> {
        let mut value = Map::new();
        for (part, arg) in parts {
            let number = number_arg(arg).filter(|v| v.abs() <= most)?;
            value.insert((*part).to_owned(), json!(number));
        }
        let mut fields = Map::new();
        fields.insert(key.to_owned(), Value::Object(value));
        Some(set(CueProperty::KindFields { value: fields }))
    };
    match (field, args) {
        (CueField::Translation, [x, y]) => {
            return pair("translation", &[("x", x), ("y", y)], MAX_TRANSLATION);
        }
        (CueField::Scale, [x, y]) => return pair("scale", &[("x", x), ("y", y)], MAX_SCALE),
        (CueField::TranslationX, [x]) => return pair("translation", &[("x", x)], MAX_TRANSLATION),
        (CueField::TranslationY, [y]) => return pair("translation", &[("y", y)], MAX_TRANSLATION),
        (CueField::ScaleX, [x]) => return pair("scale", &[("x", x)], MAX_SCALE),
        (CueField::ScaleY, [y]) => return pair("scale", &[("y", y)], MAX_SCALE),
        _ => {}
    }
    let [arg] = args else { return None };
    // One field of a Video cue's kind; the engine refuses a value out of range too, but
    // later: the range is answered here, at once.
    let kind_field = |key: &str, value: Value| {
        let mut fields = Map::new();
        fields.insert(key.to_owned(), value);
        set(CueProperty::KindFields { value: fields })
    };
    // One crop edge alone: the engine changes that edge only, so edges sent back to back (or in
    // one bundle) each hold, whatever this copy of the show holds yet.
    let crop = |edge: &str| -> Option<Command> {
        let value = number_arg(arg).filter(|v| (0.0..=MAX_CROP).contains(v))?;
        let mut crop = Map::new();
        crop.insert(edge.to_owned(), json!(value));
        Some(kind_field("crop", Value::Object(crop)))
    };
    Some(match field {
        CueField::Name => set(CueProperty::Name {
            value: string_arg(arg)?,
        }),
        // Plain words: the notes' styled parts go with the old words.
        CueField::Notes => set(CueProperty::Notes {
            value: string_arg(arg)?,
            runs: Vec::new(),
        }),
        CueField::Number => {
            let text = cue_number_arg(arg)?;
            Command::SetCueNumbers {
                numbers: vec![NumberAssignment {
                    id: cue,
                    // An empty string clears the number.
                    number: (!text.is_empty()).then_some(text),
                }],
            }
        }
        // Out of range is answered here: the engine would refuse it later.
        CueField::PreWait => set(CueProperty::PreWait {
            value: time_arg(arg)?,
        }),
        CueField::PostWait => set(CueProperty::PostWait {
            value: time_arg(arg)?,
        }),
        CueField::Duration => set(CueProperty::Duration {
            value: time_arg(arg)?,
        }),
        CueField::Armed => set(CueProperty::Armed {
            value: flag_arg(arg)?,
        }),
        CueField::Flagged => set(CueProperty::Flagged {
            value: flag_arg(arg)?,
        }),
        CueField::Opacity => kind_field(
            "opacity",
            json!(number_arg(arg).filter(|v| (0.0..=1.0).contains(v))?),
        ),
        CueField::Layer => kind_field(
            "layer",
            json!(
                number_arg(arg)
                    .filter(|v| v.fract() == 0.0 && (0.0..=f64::from(MAX_CUE_LAYER)).contains(v))?
                    as u16
            ),
        ),
        CueField::FillStage => kind_field("fill_stage", json!(flag_arg(arg)?)),
        CueField::FillStyle => kind_field(
            "fill_style",
            json!(match arg {
                OscType::Int(0) => FillStyle::Fit,
                OscType::Int(1) => FillStyle::Fill,
                OscType::Int(2) => FillStyle::Stretch,
                _ => return None,
            }),
        ),
        CueField::Smooth => kind_field("smooth", json!(flag_arg(arg)?)),
        CueField::PreserveAspectRatio => kind_field("scale_locked", json!(flag_arg(arg)?)),
        CueField::CropTop => crop("top")?,
        CueField::CropBottom => crop("bottom")?,
        CueField::CropLeft => crop("left")?,
        CueField::CropRight => crop("right")?,
        CueField::PathSmooth => kind_field("path", json!({ "smooth": flag_arg(arg)? })),
        CueField::TargetMode => kind_field(
            "target_type",
            json!(match number_arg(arg)? {
                0.0 => TargetType::Cue,
                1.0 => TargetType::Patch,
                _ => return None,
            }),
        ),
        CueField::PatchTargetId => kind_field(
            "target_patch",
            json!(PatchId(Uuid::parse_str(&string_arg(arg)?).ok()?)),
        ),
        // A Network cue's sending. Each is one field of the kind, so a peer's edits sent back to
        // back each hold. A value out of range is answered here, as for the Video fields.
        CueField::FadeType => kind_field(
            "fade_type",
            json!(match number_arg(arg)? {
                0.0 => "none",
                1.0 => "fade_1d",
                2.0 => "fade_2d",
                _ => return None,
            }),
        ),
        CueField::FadeFrom => kind_field("fade_from", json!(fade_value_arg(arg)?)),
        CueField::FadeTo => kind_field("fade_to", json!(fade_value_arg(arg)?)),
        CueField::FadeNumberType => kind_field(
            "number_type",
            json!(match number_arg(arg)? {
                0.0 => "integers",
                1.0 => "floats",
                _ => return None,
            }),
        ),
        CueField::Fps => kind_field(
            "fps",
            json!(number_arg(arg).filter(|v| {
                v.fract() == 0.0
                    && (f64::from(MIN_SEND_RATE)..=f64::from(MAX_SEND_RATE)).contains(v)
            })? as u32),
        ),
        CueField::Rate => kind_field("rate", json!(rate_arg(arg)?)),
        CueField::PreservePitch => kind_field("preserve_pitch", json!(flag_arg(arg)?)),
        CueField::ColorName => set(CueProperty::Color {
            value: CueColor::from_shared_name(&string_arg(arg)?)?,
        }),
        CueField::ContinueMode => set(CueProperty::ContinueMode {
            value: match number_arg(arg)? {
                0.0 => ContinueMode::DoNotContinue,
                1.0 => ContinueMode::AutoContinue,
                2.0 => ContinueMode::AutoFollow,
                _ => return None,
            },
        }),
        CueField::StartTime => kind_field("start_time", json!(time_arg(arg)?)),
        CueField::EndTime => kind_field("end_time", json!(time_arg(arg)?)),
        CueField::PlayCount => kind_field(
            "last_slice_play_count",
            json!(number_arg(arg).filter(|v| {
                v.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(v)
            })? as u32),
        ),
        CueField::Text => {
            let text = string_arg(arg).filter(|text| text.len() <= MAX_TEXT_CUE_BYTES)?;
            kind_field("text", json!(text))
        }
        // Looked up in the show: `set_target`, `set_file`, `set_worked_out`.
        CueField::CueTargetNumber
        | CueField::CueTargetId
        | CueField::FileTarget
        | CueField::InfiniteLoop
        | CueField::PlaylistCrossfade
        | CueField::PlaylistCrossfadeDuration
        | CueField::PlaylistLoop
        | CueField::PlaylistShuffle
        | CueField::PlaylistCurrentCue
        | CueField::PlaylistCurrentCueId
        | CueField::Level(_)
        | CueField::SliderLevel(_)
        // Not one argument: above.
        | CueField::Translation
        | CueField::TranslationX
        | CueField::TranslationY
        | CueField::Scale
        | CueField::ScaleX
        | CueField::ScaleY => return None,
        // Read-only.
        CueField::UniqueId
        // A list's, which no edit writes: `move_list_playhead`.
        | CueField::Playhead
        | CueField::PlayheadId
        | CueField::IsLoaded
        | CueField::IsRunning
        | CueField::IsPaused
        | CueField::IsBroken
        | CueField::IsAuditioning
        | CueField::IsChildAuditioning
        | CueField::CartPosition
        | CueField::CartRows
        | CueField::CartColumns
        | CueField::Type
        | CueField::DisplayName
        | CueField::DefaultName
        | CueField::ListName
        | CueField::LiveColorName
        | CueField::CurrentDuration
        | CueField::PreWaitElapsed
        | CueField::PercentPreWaitElapsed
        | CueField::PostWaitElapsed
        | CueField::PercentPostWaitElapsed
        | CueField::ActionElapsed
        | CueField::PercentActionElapsed
        | CueField::IsActionRunning
        | CueField::IsOverridden
        | CueField::IsTailingOut
        | CueField::IsNextInPlaylist
        | CueField::IsCrossfadingOut
        | CueField::IsChildFlagged
        | CueField::HasFileTargets
        | CueField::HasCueTargets
        | CueField::AllowsEditingDuration
        | CueField::Children
        | CueField::ChildrenShallow
        | CueField::ChildIds
        | CueField::ChildIdsShallow
        | CueField::ValuesForKeys
        | CueField::ValuesForKeysWithArguments
        | CueField::Levels
        | CueField::SliderLevels => return None,
    })
}

pub(super) fn string_arg(arg: &OscType) -> Option<String> {
    match arg {
        OscType::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// A cue number: text, or a number as its text.
pub(super) fn cue_number_arg(arg: &OscType) -> Option<String> {
    Some(match arg {
        OscType::String(s) => s.clone(),
        OscType::Int(i) => i.to_string(),
        OscType::Long(i) => i.to_string(),
        OscType::Float(_) | OscType::Double(_) => format_number(number_arg(arg)?),
        _ => return None,
    })
}

/// A finite number from any numeric argument.
pub(super) fn number_arg(arg: &OscType) -> Option<f64> {
    let value = match arg {
        OscType::Int(i) => f64::from(*i),
        OscType::Float(f) => f64::from(*f),
        OscType::Double(d) => *d,
        // Long values beyond 2^53 lose precision; no property here needs them.
        OscType::Long(l) => *l as f64,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

/// A fade's start or end value: any number a Network cue holds.
fn fade_value_arg(arg: &OscType) -> Option<f64> {
    number_arg(arg).filter(|v| v.abs() <= MAX_FADE_VALUE)
}

/// A time in seconds a cue can hold: 0 to a day.
fn time_arg(arg: &OscType) -> Option<f64> {
    number_arg(arg).filter(|v| (0.0..=MAX_TIME).contains(v))
}

/// A playback rate, one out of range held at the nearest end.
fn rate_arg(arg: &OscType) -> Option<f64> {
    let rate = number_arg(arg).filter(|v| *v > 0.0)?;
    Some(rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE))
}

/// The number of a row or column of the levels.
fn index_arg(arg: &OscType) -> Option<u8> {
    let whole = |v: &f64| v.fract() == 0.0 && (0.0..=f64::from(u8::MAX)).contains(v);
    number_arg(arg).filter(whole).map(|v| v as u8)
}

/// A level in dB; `-inf` in any case is silence, as is all below the lowest there is. The workspace's own limits
/// are the engine's to keep.
fn level_arg(arg: &OscType) -> Option<f64> {
    if let OscType::String(text) = arg {
        return text.eq_ignore_ascii_case("-inf").then_some(SILENCE_DB);
    }
    number_arg(arg)
        .filter(|db| *db <= MAX_DB)
        .map(|db| db.max(SILENCE_DB))
}

/// 0/1 as an integer, or an OSC boolean.
pub(super) fn flag_arg(arg: &OscType) -> Option<bool> {
    match arg {
        OscType::Bool(b) => Some(*b),
        OscType::Int(0) => Some(false),
        OscType::Int(1) => Some(true),
        _ => None,
    }
}

/// A number sent as a float, as cue-number text: `2.0` is "2", `1.5` is "1.5".
fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// The argument of `/connect`: `None` when there is none (the peer connects without a passcode),
/// else the string, or an integer as text (QLab takes `1234` sent as an int32 like the string).
/// Anything else (another type, several arguments) is `Some("")`: no passcode in the table is
/// empty, so it is a wrong passcode where the table has any, and never a connect without one.
pub fn passcode_arg(args: &[OscType]) -> Option<String> {
    match args {
        [] => None,
        [OscType::String(s)] => Some(s.clone()),
        // Numbers never match: a passcode with a leading zero cannot be told from a shorter one,
        // and QLab sends the passcode as a string.
        _ => Some(String::new()),
    }
}

/// The argument of `/updates`: 0/1 or a boolean; `None` for anything else.
pub fn updates_arg(args: &[OscType]) -> Option<bool> {
    match args {
        [arg] => flag_arg(arg),
        _ => None,
    }
}

/// The argument of `/udpReplyPort`: one int in 1-65535; `None` for anything else.
pub fn reply_port_arg(args: &[OscType]) -> Option<u16> {
    match args {
        [OscType::Int(port)] => u16::try_from(*port).ok().filter(|p| *p != 0),
        _ => None,
    }
}

/// Longest JSON body of a reply to a peer that has not proved it may ask (a passcode is set and
/// it has not sent `/connect`). Such a peer only ever gets small refusals, and may be a forged
/// source address: the cap keeps what we send at it near one unfragmented datagram (1400 bytes
/// fits a 1500-byte MTU with headers).
pub const MAX_REPLY_JSON_BYTES: usize = 1400;
/// The most a UDP datagram can carry (65535 minus IP and UDP headers). A reply to a peer that
/// may ask is allowed up to this over UDP, as QLab sends 60 KB replies.
pub const MAX_UDP_DATAGRAM_BYTES: usize = 65_507;

/// A QLab-style reply message: address `/reply` + the address that was asked, one string
/// argument holding the JSON body (`status` and `address` always, `workspace_id` for workspace
/// messages, `data` when there is a value). `path` is the asked address without any workspace
/// prefix. A body over `max_json` bytes is replaced by a plain error reply, which is smaller.
pub fn reply_message(
    workspace: WorkspaceId,
    asked: &str,
    path: &str,
    reply: &Reply,
    max_json: usize,
) -> OscMessage {
    let build = |status: &str, data: Option<&Value>, scope: Scope, extra: &[(&str, Value)]| {
        let mut body = Map::new();
        body.insert("status".into(), json!(status));
        body.insert(
            "address".into(),
            json!(match scope {
                Scope::Workspace => format!(
                    "/workspace/{}{}",
                    upper(workspace),
                    reply.path.as_deref().unwrap_or(path)
                ),
                Scope::App | Scope::Bare => asked.to_owned(),
            }),
        );
        if scope == Scope::Workspace {
            body.insert("workspace_id".into(), json!(upper(workspace)));
        }
        if let Some(data) = data {
            body.insert("data".into(), data.clone());
        }
        for (key, value) in extra {
            body.insert((*key).to_owned(), value.clone());
        }
        Value::Object(body).to_string()
    };
    let addr = format!("/reply{asked}");
    let mut body = build(reply.status, reply.data.as_ref(), reply.scope, &reply.extra);
    if body.len() > max_json {
        body = build(STATUS_ERROR, None, reply.scope, &[]);
    }
    OscMessage {
        addr,
        args: vec![OscType::String(body)],
    }
}
