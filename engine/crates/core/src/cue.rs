// SPDX-License-Identifier: GPL-3.0-or-later

//! Cues and their kinds. Times are seconds (f64), levels are dB (f64).

use std::borrow::Cow;
use std::num::NonZeroU32;

use serde::{Deserialize, Deserializer, Serialize};

use crate::effects::{Effects, Medium};
use crate::fade_curve::CurveShape;
use crate::media_path::file_name;
use crate::model::{CueId, NetworkPatchId, PatchId, StageId};
use crate::picture::PictureLook;
use crate::playback_rate::{FadeRate, Playback};
use crate::timecode::TimecodeRate;
use crate::video_geometry::VideoGeometry;
use crate::video_sound::VideoSound;
use crate::video_text::{TextRun, TextStyle};
use crate::video_timing::VideoTiming;

/// Levels at or below this are silence (−∞). The file writes this value for silence.
pub const SILENCE_DB: f64 = -120.0;
/// Highest level a fader may hold. Validation clamps anything above it.
pub const MAX_DB: f64 = 12.0;
/// The workspace's volume limits (PB-11; QLab 5 Workspace Settings, Audio, Volume Limits): the
/// range every level in the workspace lives in. Above the maximum is clamped to it; at or below
/// the minimum is silence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelLimits {
    pub max_db: f64,
    pub min_db: f64,
}

/// The default limits, and the ranges a limit may be set in (QLab 5 manual pp. 105-108). The
/// maximum may not exceed [`MAX_DB`], the highest level a fader can hold.
pub const DEFAULT_OUTPUT_MAX_DB: f64 = 12.0;
pub const DEFAULT_OUTPUT_MIN_DB: f64 = -60.0;
pub const OUTPUT_MAX_DB_RANGE: (f64, f64) = (-30.0, MAX_DB);
pub const OUTPUT_MIN_DB_RANGE: (f64, f64) = (-180.0, -40.0);

impl Default for LevelLimits {
    fn default() -> Self {
        Self {
            max_db: DEFAULT_OUTPUT_MAX_DB,
            min_db: DEFAULT_OUTPUT_MIN_DB,
        }
    }
}

impl LevelLimits {
    /// [`Self::apply`] for a level a command or a sweep puts within the limits: a value outside
    /// what a level may be at all (not a number, above [`MAX_DB`], below both silence and the
    /// minimum) is returned as it is, for validation to refuse, so garbage is never quietly turned
    /// into a level. A minimum below silence (down to -180 dB, QLab's lowest) makes every level
    /// from it up to [`SILENCE_DB`] silence.
    pub fn limit(self, db: f64) -> f64 {
        if (self.min_db.min(SILENCE_DB)..=MAX_DB).contains(&db) {
            self.apply(db)
        } else {
            db
        }
    }

    /// `db` within the limits: above the maximum is the maximum; at or below the minimum (or
    /// [`SILENCE_DB`], or not a number) is [`SILENCE_DB`].
    pub fn apply(self, db: f64) -> f64 {
        if db.is_nan() || db <= self.min_db.max(SILENCE_DB) {
            SILENCE_DB
        } else if db > self.max_db {
            self.max_db
        } else {
            db
        }
    }
}

/// Longest time any time field may hold (24 h). Validation clamps anything above it.
pub const MAX_TIME: f64 = 24.0 * 60.0 * 60.0;
/// Most channels a media file (and so a crosspoint input) may have (AUD-03).
pub const MAX_CHANNELS: u32 = 64;
/// Most cue outputs a patch (and so a cue's levels, crosspoint outputs and gangs) may have
/// (AUD-07; QLab 5 allows 1 to 128).
pub const MAX_CUE_OUTPUTS: u32 = 128;
/// Most device outputs a patch can route to: the audio engine opens at most this many outputs
/// of a device (AUD-03). The engine crate tests that the two limits agree.
pub const MAX_DEVICE_OUTPUTS: u32 = 64;
/// Most slice markers an Audio cue may hold. The audio engine plays at most 256 slice entries
/// (`openlab_audio::MAX_SLICES`): n markers make n + 1 slices, and a start offset inside a slice
/// splits it in two. The engine crate tests that the two limits agree.
pub const MAX_SLICE_MARKERS: usize = 254;

/// One cue. Fields common to every kind live here; the rest is in `kind`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub id: CueId,
    /// Free text, unique within the workspace when set (CUE-01).
    pub number: Option<String>,
    pub name: String,
    pub notes: String,
    /// Parts of the notes styled apart from the rest, in order (QLab 5 manual p. 127: notes can
    /// be styled). Absent in a file: none, plain notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes_runs: Vec<TextRun>,
    pub color: CueColor,
    /// The colour the row shows once the cue has been started, until Reset All, a reset of the
    /// cue or the show is reopened; `none` = no second colour (QLab 5's locked second colour).
    /// Absent in a file: `none`.
    #[serde(default = "no_color")]
    pub second_color: CueColor,
    pub flagged: bool,
    /// Disarmed cues are skipped when triggered (CUE-07).
    pub armed: bool,
    /// Loaded when the cue before it at its level starts. Absent in a file: off.
    #[serde(default)]
    pub auto_load: bool,
    /// A disarmed cue with this set is passed over as if it were not there: GO, continues and
    /// groups go straight to the cue after it, and its own continue never fires. No effect on an
    /// armed cue. Absent in a file: off.
    #[serde(default)]
    pub skip_if_disarmed: bool,
    pub pre_wait: f64,
    pub post_wait: f64,
    pub continue_mode: ContinueMode,
    pub triggers: Triggers,
    /// What a trigger does while the cue is already active (QLab 5's "second trigger").
    pub second_trigger: SecondTrigger,
    /// Releasing the hotkey or MIDI key that triggers the cue counts as a second trigger.
    pub second_trigger_on_release: bool,
    /// When its action starts, the other cues in a scope fade out and stop. Absent in a file: off.
    #[serde(default)]
    pub fade_and_stop_others: FadeAndStopOthers,
    /// While its action runs, every other audio cue of its list is ducked or boosted. Absent in
    /// a file: off.
    #[serde(default)]
    pub duck_others: DuckOthers,
    /// The cue's tile when it is a cue of a cart (CL-04): each cue of a cart has one, no two the
    /// same, on the cart's grid; a cue anywhere else has none. Absent: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cart_position: Option<crate::cart::CartPosition>,
    pub kind: CueKind,
}

/// "Duck or boost others" (QLab 5 Triggers tab, manual p. 130): while the cue's action runs
/// (from the end of its pre-wait), every other audio cue of its cue list plays `db` louder
/// (negative: quieter), reached over `duration` seconds and undone over the same time when it
/// ends. Kept with its settings while off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuckOthers {
    pub enabled: bool,
    /// The change in dB, [`SILENCE_DB`] (silence) to [`MAX_DB`]; negative ducks, positive boosts.
    pub db: f64,
    /// Seconds, 0 to [`MAX_TIME`].
    pub duration: f64,
}

impl Default for DuckOthers {
    /// Off, -12 dB, one second.
    fn default() -> Self {
        Self {
            enabled: false,
            db: -12.0,
            duration: 1.0,
        }
    }
}

/// "Fade and stop others" (QLab 5 Triggers tab, manual pp. 129-130): when the cue's action
/// starts, every other active cue in `scope` fades out over `duration` seconds and stops. Kept
/// with its settings while off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FadeAndStopOthers {
    pub enabled: bool,
    pub scope: OthersScope,
    /// Seconds, 0 to [`MAX_TIME`]; 0 stops them at once.
    pub duration: f64,
}

impl Default for FadeAndStopOthers {
    /// Off, peers, one second (QLab's defaults).
    fn default() -> Self {
        Self {
            enabled: false,
            scope: OthersScope::Peers,
            duration: 1.0,
        }
    }
}

/// Which other cues "fade and stop others" reaches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OthersScope {
    /// The cues at the same level: the other cues of its group, or of its list at the top level,
    /// each with everything inside it.
    #[default]
    Peers,
    /// Every other cue of its cue list.
    List,
    /// Every other cue of the workspace.
    All,
}

fn no_color() -> CueColor {
    CueColor::None
}

impl Cue {
    /// Whether the cue is passed over as if absent: disarmed with `skip_if_disarmed` (QLab 5,
    /// manual p. 128). `armed` is the cue's armed state as the caller knows it (an Arm/Disarm cue
    /// may have changed it in the call under way).
    pub fn skipped(&self, armed: bool) -> bool {
        !armed && self.skip_if_disarmed
    }

    /// The post-wait the cue runs with: a Wait cue's is its duration, whatever `post_wait`
    /// holds (QLab 5, manual p. 688; measured in 5.6.5), so an auto-continue after a Wait cue
    /// fires when the wait ends.
    pub fn effective_post_wait(&self) -> f64 {
        match &self.kind {
            CueKind::Wait { duration } => *duration,
            _ => self.post_wait,
        }
    }

    /// Child cues of a Group; empty for every other kind.
    pub fn children(&self) -> &[Cue] {
        match &self.kind {
            CueKind::Group { children, .. } => children,
            _ => &[],
        }
    }

    /// The name to show for the cue (QLab check R2). Assigning a file never writes
    /// `name`: an empty `name` means "named after the file", so a rename of the file shows at
    /// once and a name the user typed is never touched. The file name keeps its extension and
    /// is shown as stored (no case or Unicode-form change). OSC and the model still see `name`.
    pub fn display_name(&self) -> Cow<'_, str> {
        display_name(self)
    }

    /// The name it is shown by while none is typed.
    pub fn default_name(&self) -> Cow<'_, str> {
        default_name(&self.kind)
    }
}

/// See [`Cue::display_name`].
pub fn display_name(cue: &Cue) -> Cow<'_, str> {
    if !cue.name.is_empty() {
        return Cow::Borrowed(&cue.name);
    }
    cue.default_name()
}

fn default_name(kind: &CueKind) -> Cow<'_, str> {
    match kind {
        // Split on `/` only: a backslash is a legal macOS file-name character, and Windows
        // separators were converted when the `MediaRef` was made.
        CueKind::Audio {
            media: Some(media), ..
        }
        | CueKind::Video {
            media: Some(media), ..
        } => Cow::Borrowed(file_name(media.as_str())),
        // A Text cue is named after its text's first line, as far as a cue name goes.
        CueKind::Text { style, .. } => Cow::Borrowed(text_cue_name(&style.text)),
        // A Timecode cue is named after the label it starts at (QLab 5 manual p. 378).
        CueKind::Timecode {
            rate, start_frame, ..
        } => Cow::Owned(rate.label(*start_frame)),
        _ => Cow::Borrowed(""),
    }
}

/// The most characters of a Text cue's text its name takes.
const TEXT_CUE_NAME_CHARS: usize = 64;

/// The name a Text cue's text, or a Network cue's text or hex message, gives it: its first line, at most [`TEXT_CUE_NAME_CHARS`]
/// characters.
pub fn text_cue_name(text: &str) -> &str {
    let line = text.split('\n').next().unwrap_or("");
    match line.char_indices().nth(TEXT_CUE_NAME_CHARS) {
        Some((end, _)) => line.get(..end).unwrap_or(line),
        None => line,
    }
}

/// A cue's highlight colour: eight basic colours, then twelve more (QLab 5.2's twenty, manual
/// p. 127; named in openLab's own words).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CueColor {
    None,
    Red,
    Orange,
    Yellow,
    Green,
    Cyan,
    Blue,
    Purple,
    Magenta,
    DarkRed,
    Apricot,
    Olive,
    DarkGreen,
    LightBlue,
    Navy,
    Indigo,
    Lilac,
    Plum,
    Raspberry,
    Pink,
    Grey,
}

impl CueColor {
    /// Every colour, with the name QLab 5 has for it in its files and over OSC.
    const SHARED_NAMES: [(Self, &str); 21] = [
        (Self::None, "none"),
        (Self::Red, "red"),
        (Self::Orange, "orange"),
        (Self::Yellow, "yellow"),
        (Self::Green, "green"),
        (Self::Cyan, "cyan"),
        (Self::Blue, "blue"),
        (Self::Purple, "purple"),
        (Self::Magenta, "magenta"),
        (Self::DarkRed, "crimson"),
        (Self::Apricot, "peach"),
        (Self::Olive, "olive"),
        (Self::DarkGreen, "forest"),
        (Self::LightBlue, "sky blue"),
        (Self::Navy, "midnight"),
        (Self::Indigo, "indigo"),
        (Self::Lilac, "lavender"),
        (Self::Plum, "plum"),
        (Self::Raspberry, "berry"),
        (Self::Pink, "hot pink"),
        (Self::Grey, "gray"),
    ];

    /// Its name over OSC, which remotes made for QLab 5 know.
    pub fn shared_name(self) -> &'static str {
        (Self::SHARED_NAMES.iter())
            .find(|(color, _)| *color == self)
            .map_or("none", |(_, name)| name)
    }

    /// The colour of that name.
    pub fn from_shared_name(name: &str) -> Option<Self> {
        let name = if name == "grey" { "gray" } else { name };
        (Self::SHARED_NAMES.iter())
            .find(|(_, known)| *known == name)
            .map(|(color, _)| *color)
    }
}

impl CueColor {
    /// Every colour, `None` first, then the basic eight and the twelve more, in menu order.
    pub const ALL: [CueColor; 21] = [
        Self::None,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Cyan,
        Self::Blue,
        Self::Purple,
        Self::Magenta,
        Self::DarkRed,
        Self::Apricot,
        Self::Olive,
        Self::DarkGreen,
        Self::LightBlue,
        Self::Navy,
        Self::Indigo,
        Self::Lilac,
        Self::Plum,
        Self::Raspberry,
        Self::Pink,
        Self::Grey,
    ];
}

/// What happens after this cue starts (CUE-03).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinueMode {
    DoNotContinue,
    /// Start the next cue when this one's post-wait elapses, counted from the start of its
    /// action (after the pre-wait); post-wait 0 = when the action starts.
    AutoContinue,
    /// Start the next cue when this one's action completes; the post-wait is not used.
    AutoFollow,
}

/// Which loop of an Audio target a Devamp cue leaves: QLab 5's "Devamp currently looping slice"
/// and "Devamp looping cue" (check D7). openLab has no play count for the whole cue: a
/// cue without slice markers loops as a whole through `last_slice_play_count`, which is the
/// cue's loop; with markers, every loop is a slice's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevampMode {
    /// "Devamp currently looping slice": leaves whatever loop is playing and moves on to the
    /// next slice (what openLab did before the modes; shows from version 2 get it).
    #[default]
    CurrentSlice,
    /// "Devamp looping cue": leaves the cue's own loop; on a cue with slice markers (whose
    /// loops are all slices' loops) it does nothing.
    LoopingCue,
}

/// What a trigger (GO, a Start cue, a continue, a hotkey, OSC, …) does to a cue that is already
/// active: pre-waiting, running, post-waiting, paused, fading or stopping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecondTrigger {
    /// Ignored (a paused cue resumes).
    #[default]
    Nothing,
    /// Fade out over the workspace's panic duration, then stop.
    Panic,
    Stop,
    HardStop,
    /// Hard stop, then start again from the top.
    HardStopAndRestart,
    /// Leave the loop after the current pass; nothing if the cue cannot devamp.
    Devamp,
    /// Playlist groups only: play the child after the one playing.
    PlayNext,
    /// Playlist groups only: play the child before the one playing.
    PlayPrevious,
}

impl SecondTrigger {
    /// Whether the option only means something on a Playlist group (elsewhere it acts as
    /// [`SecondTrigger::Nothing`] and validation warns).
    pub fn playlist_only(self) -> bool {
        matches!(self, Self::PlayNext | Self::PlayPrevious)
    }

    /// The option as it applies to a cue of `kind`: a playlist-only option on any other cue is
    /// [`SecondTrigger::Nothing`].
    pub fn effective(self, kind: &CueKind) -> Self {
        let playlist = matches!(
            kind,
            CueKind::Group {
                mode: GroupMode::Playlist { .. },
                ..
            }
        );
        if self.playlist_only() && !playlist {
            Self::Nothing
        } else {
            self
        }
    }
}

/// The ways to start a cue directly (CUE-09). OSC starts a cue by its number or id
/// (`/cue/{number}/start`), not by an address of its own, as in QLab 5.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Triggers {
    pub hotkey: Option<Hotkey>,
    /// Whether `hotkey` starts the cue. Off keeps the key, which then starts nothing. Absent in
    /// a file: on (a show from before the switch had only working hotkeys).
    #[serde(default = "enabled")]
    pub hotkey_enabled: bool,
    /// Starts the cue at a time of day (TRG-05). Left out when it is a new cue's (off, at
    /// midnight, every day); absent in a file: that.
    #[serde(default, skip_serializing_if = "WallClockTrigger::is_default")]
    pub wall_clock: WallClockTrigger,
    /// Starts the cue on a MIDI voice message (TRG-02; QLab 5 manual p. 129). Left out when it
    /// is a new cue's (off); absent in a file: that.
    #[serde(default, skip_serializing_if = "crate::midi::MidiTrigger::is_default")]
    pub midi: crate::midi::MidiTrigger,
    /// Starts the cue when its list's incoming timecode reaches a time (CUE-09, TRG-04; QLab 5
    /// manual p. 129). Left out when it is a new cue's (off, at 0:00:00:00); absent: that.
    #[serde(default, skip_serializing_if = "crate::TimecodeTrigger::is_default")]
    pub timecode: crate::TimecodeTrigger,
}

fn enabled() -> bool {
    true
}

/// "Wall clock trigger" (QLab 5 Triggers tab, manual p. 129): starts the cue when the computer's
/// local time reaches `hours:minutes:seconds` on one of `days`, while the workspace is open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallClockTrigger {
    pub enabled: bool,
    /// 0 to 23 (validation turns a trigger with a time out of range off).
    pub hours: u8,
    /// 0 to 59.
    pub minutes: u8,
    /// 0 to 59.
    pub seconds: u8,
    /// The days of the week it starts the cue on; absent in a file: every day.
    #[serde(default)]
    pub days: Weekdays,
    /// The inspector shows the time on a 12-hour clock with AM or PM, instead of 0 to 23. Only
    /// how the time is shown and typed; `hours` is always 0 to 23.
    #[serde(default, skip_serializing_if = "is_false")]
    pub twelve_hour: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for WallClockTrigger {
    /// Off, at midnight, every day: what a new cue has.
    fn default() -> Self {
        Self {
            enabled: false,
            hours: 0,
            minutes: 0,
            seconds: 0,
            days: Weekdays::EVERY_DAY,
            twelve_hour: false,
        }
    }
}

impl WallClockTrigger {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Seconds after local midnight it fires at; `None` when the time is out of range.
    pub fn second_of_day(&self) -> Option<u32> {
        (self.hours < 24 && self.minutes < 60 && self.seconds < 60).then(|| {
            u32::from(self.hours) * 3600 + u32::from(self.minutes) * 60 + u32::from(self.seconds)
        })
    }
}

/// A day of the week, as the file names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}

impl Weekday {
    pub const ALL: [Self; 7] = [
        Self::Sunday,
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
    ];

    /// The day of local day number `day` (days since 1970-01-01, a Thursday).
    pub fn of_day(day: i64) -> Self {
        // rem_euclid(7) is 0..=6, so the index is always in range.
        let index = usize::try_from((day + 4).rem_euclid(7)).unwrap_or(0);
        Self::ALL.get(index).copied().unwrap_or(Self::Sunday)
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// A set of days of the week; in the file a list of day names (repeats count once).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<Weekday>", into = "Vec<Weekday>")]
pub struct Weekdays(u8);

impl Weekdays {
    pub const EVERY_DAY: Self = Self(0b111_1111);
    pub const NONE: Self = Self(0);

    pub fn contains(self, day: Weekday) -> bool {
        self.0 & day.bit() != 0
    }

    pub fn with(self, day: Weekday, on: bool) -> Self {
        if on {
            Self(self.0 | day.bit())
        } else {
            Self(self.0 & !day.bit())
        }
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl Default for Weekdays {
    fn default() -> Self {
        Self::EVERY_DAY
    }
}

impl From<Vec<Weekday>> for Weekdays {
    fn from(days: Vec<Weekday>) -> Self {
        days.into_iter()
            .fold(Self::NONE, |set, day| set.with(day, true))
    }
}

impl From<Weekdays> for Vec<Weekday> {
    fn from(set: Weekdays) -> Self {
        Weekday::ALL
            .into_iter()
            .filter(|d| set.contains(*d))
            .collect()
    }
}

impl Triggers {
    /// The key that starts the cue: its hotkey while that trigger is enabled.
    pub fn active_hotkey(&self) -> Option<&Hotkey> {
        self.hotkey.as_ref().filter(|_| self.hotkey_enabled)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hotkey {
    /// Lower-case key name as defined by the UI, e.g. `"a"`, `"space"`, `"f5"`.
    pub key: String,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    /// Option on macOS.
    pub alt: bool,
    pub command: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    Linear,
    EqualPower,
    SCurve,
    Logarithmic,
    Exponential,
}

/// A fade's length and shape. Duration 0 = no fade.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FadeSpec {
    pub duration: f64,
    pub curve: FadeCurve,
}

/// Path to a media file as stored in the show file: forward slashes, relative to the show
/// file's folder or absolute (NFR-32). Windows absolute paths (`C:\…`, `\\server\…`) are
/// converted to forward slashes on construction and on load. Other backslashes are kept: they are
/// legal in macOS file names. Native paths from the OS go through `portable_ref`, which also converts relative Windows paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct MediaRef(String);

impl MediaRef {
    pub fn new(path: impl Into<String>) -> Self {
        let path = path.into();
        let bytes = path.as_bytes();
        let drive = matches!(bytes, [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic());
        if drive || path.starts_with(r"\\") {
            Self(path.replace('\\', "/"))
        } else {
            Self(path)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for MediaRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// How a slice plays (QLab 5 manual p. 179: a number of times, without end, or not at all).
///
/// Stored as a number for a count, the number 0 for [`PlayCount::Endless`] and the string
/// `"skip"` for [`PlayCount::Skip`] (docs/file-format.md §5.3). The stored 0 is not the 0 a user
/// types for a skipped slice: it is what "loop until devamped" was written as before a slice
/// could be skipped, so those shows still mean what they meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayCount {
    /// Plays this many times in a row.
    Times(NonZeroU32),
    /// Loops until devamped or stopped.
    Endless,
    /// Not played: playback goes from the end of the slice before it straight to the start of
    /// the next slice that plays.
    Skip,
}

impl PlayCount {
    /// Played once: a new slice's count.
    pub const ONCE: Self = Self::Times(NonZeroU32::MIN);

    /// The count a stored number means: 0 is [`PlayCount::Endless`].
    pub fn from_stored(n: u32) -> Self {
        NonZeroU32::new(n).map_or(Self::Endless, Self::Times)
    }
}

impl From<u32> for PlayCount {
    /// As [`PlayCount::from_stored`].
    fn from(n: u32) -> Self {
        Self::from_stored(n)
    }
}

/// What a skipped slice's play count is stored as.
const STORED_SKIP: &str = "skip";

impl Serialize for PlayCount {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Times(n) => serializer.serialize_u32(n.get()),
            Self::Endless => serializer.serialize_u32(0),
            Self::Skip => serializer.serialize_str(STORED_SKIP),
        }
    }
}

impl<'de> Deserialize<'de> for PlayCount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Stored;
        impl serde::de::Visitor<'_> for Stored {
            type Value = PlayCount;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(
                    f,
                    "a whole number from 0 to {} or \"{STORED_SKIP}\"",
                    u32::MAX
                )
            }

            fn visit_u64<E: serde::de::Error>(self, n: u64) -> Result<PlayCount, E> {
                u32::try_from(n)
                    .map(PlayCount::from_stored)
                    .map_err(|_| E::invalid_value(serde::de::Unexpected::Unsigned(n), &self))
            }

            fn visit_i64<E: serde::de::Error>(self, n: i64) -> Result<PlayCount, E> {
                u64::try_from(n)
                    .map_err(|_| E::invalid_value(serde::de::Unexpected::Signed(n), &self))
                    .and_then(|n| self.visit_u64(n))
            }

            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<PlayCount, E> {
                if s == STORED_SKIP {
                    Ok(PlayCount::Skip)
                } else {
                    Err(E::invalid_value(serde::de::Unexpected::Str(s), &self))
                }
            }
        }
        deserializer.deserialize_any(Stored)
    }
}

/// End of a slice. The slice that ends here plays as `play_count` says.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SliceMarker {
    /// Seconds from the start of the file.
    pub time: f64,
    pub play_count: PlayCount,
}

/// A routing-matrix crosspoint: file channel `input` → cue output `output`, both 0-based.
/// Muting keeps `db`, so unmuting restores the level.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Crosspoint {
    pub input: u32,
    pub output: u32,
    pub db: f64,
    pub mute: bool,
}

/// One cue output's level. Muting keeps `db`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueOutput {
    pub db: f64,
    pub mute: bool,
}

/// An Audio cue's levels and routing (AUD-06, AUD-08).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CueLevels {
    pub master_db: f64,
    /// Cue output `i` feeds output `i` of the cue's patch. At most [`MAX_CUE_OUTPUTS`]; outputs
    /// beyond the patch's are kept but silent.
    pub outputs: Vec<CueOutput>,
    /// Sparse: crosspoints not listed are silent.
    pub crosspoints: Vec<Crosspoint>,
    /// Sets of cue output indices whose levels move together.
    pub gangs: Vec<Vec<u32>>,
    /// The level of each file channel (`input_db[i]` for channel `i`) going into the routing
    /// matrix, before its crosspoints. At most [`MAX_CHANNELS`]; a channel not listed is at 0 dB.
    /// A Fade cue moves it only with its own `input_db`. Absent in a file: none listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_db: Vec<f64>,
    /// The cue's trim: a level applied after its levels and every Fade cue's change to them, so
    /// no Fade, OSC or other automation moves it (QLab 5's Trim tab). Absent in a file: 0 dB.
    #[serde(default, skip_serializing_if = "is_unity")]
    pub trim_db: f64,
    /// Each cue output's trim (`output_trim_db[o]` for output `o`), applied as [`Self::trim_db`]
    /// is. At most [`MAX_CUE_OUTPUTS`]; an output not listed is at 0 dB, and entries past the
    /// patch's outputs are kept. Absent in a file: none listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_trim_db: Vec<f64>,
}

/// A trim of 0 dB, which the file leaves out.
fn is_unity(db: &f64) -> bool {
    *db == 0.0
}

impl CueLevels {
    /// Every level it holds, to change: main, outputs, crosspoints, inputs and trims.
    pub fn each_level_mut(&mut self, mut f: impl FnMut(&mut f64)) {
        f(&mut self.master_db);
        self.outputs.iter_mut().for_each(|o| f(&mut o.db));
        self.crosspoints.iter_mut().for_each(|c| f(&mut c.db));
        self.input_db.iter_mut().for_each(&mut f);
        f(&mut self.trim_db);
        self.output_trim_db.iter_mut().for_each(&mut f);
    }
}

impl CueKind {
    /// Puts every level this cue holds within `limits`. Whether anything changed. A Fade's
    /// levels for a cue target are left alone unless `fades` (they are changes in dB when the Fade targets a
    /// Group, which a limit on levels does not apply to; the cue engine limits the result).
    pub fn clamp_levels(&mut self, limits: LevelLimits, fades: bool) -> bool {
        let mut changed = false;
        let mut set = |db: &mut f64| {
            let new = limits.limit(*db);
            if new != *db {
                *db = new;
                changed = true;
            }
        };
        match self {
            Self::Audio { .. } | Self::Video { .. } | Self::Mic { .. } => {
                if let Some(levels) = self.levels_mut() {
                    levels.each_level_mut(&mut set);
                }
            }
            Self::Fade {
                levels,
                patch_levels,
                ..
            } => {
                if fades {
                    levels.master_db.iter_mut().for_each(&mut set);
                    levels.output_db.iter_mut().flatten().for_each(&mut set);
                    levels.crosspoints.iter_mut().for_each(|c| set(&mut c.db));
                    levels.input_db.iter_mut().flatten().for_each(&mut set);
                }
                // A patch's levels, whatever the cue target is.
                patch_levels.each_mut(&mut set);
            }
            _ => {}
        }
        changed
    }
}

/// A crosspoint level a Fade cue moves to.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FadeCrosspoint {
    pub input: u32,
    pub output: u32,
    pub db: f64,
}

/// The levels a Fade cue moves its target to. Only parameters that are set are faded; mutes are
/// never changed by a fade.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FadeLevels {
    pub master_db: Option<f64>,
    /// Indexed by cue output; `None` leaves that output alone.
    pub output_db: Vec<Option<f64>>,
    /// Listed crosspoints fade to their `db`; unlisted ones are left alone.
    pub crosspoints: Vec<FadeCrosspoint>,
    /// Sets of cue output indices whose levels move together when edited, as an Audio cue's
    /// `gangs` (QLab 5 manual p. 200). Absent in a file: none. Boxed so a cue's kind stays small.
    #[serde(default, skip_serializing_if = "<[Vec<u32>]>::is_empty")]
    pub gangs: Box<Vec<Vec<u32>>>,
    /// The input level of each of the target's file channels (`input_db[i]` for channel `i`),
    /// indexed as an Audio cue's `input_db`; `None` leaves that input alone. At most
    /// [`MAX_CHANNELS`], each at most 0 dB. Moved only on the Fade's own target, never on the
    /// cues inside a Group. Absent in a file: none. Boxed, as `gangs`.
    #[serde(default, skip_serializing_if = "<[Option<f64>]>::is_empty")]
    pub input_db: Box<Vec<Option<f64>>>,
}

/// How a Fade cue's levels are read for an Audio target (a Group target always moves by them).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FadeMode {
    /// The target's levels end at the Fade's.
    #[default]
    Absolute,
    /// Each level moves by the Fade's dB from where it is when the Fade starts.
    Relative,
}

/// What a Fade or Reset cue acts on (QLab 5 manual pp. 119-121): a cue, or an output patch of
/// the workspace. Absent in a file: a cue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetType {
    #[default]
    Cue,
    Patch,
    /// What a file or a command holds that is neither; validation makes it `cue` with a
    /// warning. Written as a name that reads back as this, so writing never fails.
    #[serde(other)]
    Invalid,
}

impl TargetType {
    /// The value written when absent.
    pub fn is_cue(&self) -> bool {
        *self == Self::Cue
    }
}

/// The levels a Fade cue aimed at an output patch moves the patch to, as the patch editor's
/// routing matrix holds them: its master, each cue output's level, each crosspoint (cue output
/// to device output, 0-based) and each device output's level. Only what is set is faded; mutes
/// are never changed by a fade.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PatchFadeLevels {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_db: Option<f64>,
    /// Indexed by the patch's cue output; `None` leaves that output alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_db: Vec<Option<f64>>,
    /// Listed crosspoints fade to their `db`; unlisted ones are left alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crosspoints: Vec<crate::model::PatchCrosspoint>,
    /// Indexed by device output; `None` leaves that output alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub device_output_db: Vec<Option<f64>>,
}

impl PatchFadeLevels {
    /// Whether no level is set (`skip_serializing_if`).
    pub fn is_empty(&self) -> bool {
        self.master_db.is_none()
            && self.output_db.iter().all(Option::is_none)
            && self.crosspoints.is_empty()
            && self.device_output_db.iter().all(Option::is_none)
    }

    /// Every level set, as dB to change (`clamp_levels`).
    fn each_mut(&mut self, mut f: impl FnMut(&mut f64)) {
        self.master_db.iter_mut().for_each(&mut f);
        self.output_db.iter_mut().flatten().for_each(&mut f);
        self.crosspoints.iter_mut().for_each(|c| f(&mut c.db));
        self.device_output_db.iter_mut().flatten().for_each(&mut f);
    }
}

/// How a Group starts its children (CT-22).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GroupMode {
    /// Start all children together, each after its own pre-wait.
    Timeline,
    StartFirstAndEnter,
    StartFirstAndGoToNext,
    /// Play children one after another.
    Playlist {
        #[serde(rename = "loop")]
        loop_: bool,
        shuffle: bool,
    },
    StartRandom,
}

/// How a Playlist group blends its children, kept beside the group's mode so that a change of
/// mode and back keeps it. Each child rises over `duration` seconds from its start and falls
/// over `duration` seconds before its end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistCrossfade {
    pub on: bool,
    /// Seconds, 0 to [`MAX_TIME`].
    pub duration: f64,
    /// The level of the child that leaves, over the crossfade.
    pub fade_out: CrossfadeSide,
    /// The level of the child that arrives.
    pub fade_in: CrossfadeSide,
}

/// The time a new crossfade takes, seconds.
pub const DEFAULT_CROSSFADE_SECONDS: f64 = 3.0;

impl Default for PlaylistCrossfade {
    fn default() -> Self {
        Self {
            on: false,
            duration: DEFAULT_CROSSFADE_SECONDS,
            fade_out: CrossfadeSide::default(),
            fade_in: CrossfadeSide::default(),
        }
    }
}

impl PlaylistCrossfade {
    /// Whether it is that of a group nobody has set one on (`skip_serializing_if`).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Puts right every value it may not hold and names the fields it did that to.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let mut fields = Vec::new();
        if !self.duration.is_finite() {
            self.duration = DEFAULT_CROSSFADE_SECONDS;
            fields.push("crossfade.duration");
        } else if !(0.0..=MAX_TIME).contains(&self.duration) {
            self.duration = self.duration.clamp(0.0, MAX_TIME);
            fields.push("crossfade.duration");
        }
        if self.fade_out.repair() {
            fields.push("crossfade.fade_out");
        }
        if self.fade_in.repair() {
            fields.push("crossfade.fade_in");
        }
        fields
    }
}

/// One side of a crossfade: its curve, and where in the crossfade's time it begins and ends
/// (parts of it, `0 <= start < end <= 1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrossfadeSide {
    pub shape: CurveShape,
    pub start: f64,
    pub end: f64,
}

impl Default for CrossfadeSide {
    fn default() -> Self {
        Self {
            shape: CurveShape::default(),
            start: 0.0,
            end: 1.0,
        }
    }
}

impl CrossfadeSide {
    /// A shape it may not hold gets the default one, ends out of order or range the whole time.
    fn repair(&mut self) -> bool {
        let mut repaired = false;
        if !self.shape.is_valid() {
            self.shape = CurveShape::default();
            repaired = true;
        }
        if !(0.0 <= self.start && self.start < self.end && self.end <= 1.0) {
            (self.start, self.end) = (0.0, 1.0);
            repaired = true;
        }
        repaired
    }
}

/// A typed OSC argument.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OscArg {
    Int {
        value: i32,
    },
    Float {
        /// Not a number once what it was read from is not a finite `f32`: refused in a command
        /// and repaired on load ([`Self::is_damaged`]).
        #[serde(deserialize_with = "finite_or_nan")]
        value: f32,
    },
    String {
        value: String,
    },
    Bool {
        value: bool,
    },
}

impl OscArg {
    /// Its number was read from one too large for an `f32`, or from none (`null`, which is how
    /// such a number is written).
    pub fn is_damaged(&self) -> bool {
        matches!(self, Self::Float { value } if !value.is_finite())
    }
}

/// An `f32` from any JSON number or `null`. One too large for it would be infinite and written
/// again as `null`, so both read as the same mark, which reads back from what it is written as.
fn finite_or_nan<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    let value = Option::<f32>::deserialize(deserializer)?;
    Ok(value.filter(|v| v.is_finite()).unwrap_or(f32::NAN))
}

/// The v0.0.1 cue kinds. Targets are cue ids, never numbers; `None` = not yet set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CueKind {
    /// Plays a media file (CT-01). Duration is not stored; it comes from the media.
    Audio {
        /// `None` until a file is assigned.
        media: Option<MediaRef>,
        patch: PatchId,
        /// Trim in point, seconds from the start of the file.
        start_time: f64,
        /// Trim out point; `None` = end of file.
        end_time: Option<f64>,
        fade_in: FadeSpec,
        fade_out: FadeSpec,
        /// The built-in fades' own shape and lock, followed instead of the fades' `curve`s.
        /// `None` (or absent in a file): the fades follow their curves, kept to the trims.
        #[serde(default)]
        fade_shape: Option<Box<crate::fade_curve::BuiltInFadeShape>>,
        slices: Vec<SliceMarker>,
        /// How the slice after the last marker plays.
        last_slice_play_count: PlayCount,
        levels: Box<CueLevels>,
        /// Decode the whole file into memory when loaded (AUD-05).
        preload: bool,
        /// How fast the file plays (AUD-13), [`MIN_PLAYBACK_RATE`](crate::MIN_PLAYBACK_RATE) to
        /// [`MAX_PLAYBACK_RATE`](crate::MAX_PLAYBACK_RATE). The trims, markers and fades stay in
        /// the file's time. Absent in a file: 1.
        #[serde(default = "crate::playback_rate::one")]
        rate: f64,
        /// The pitch stays as recorded at any rate; off, it follows the rate. Absent in a file:
        /// off.
        #[serde(default)]
        preserve_pitch: bool,
        /// The effects its sound goes through, in order, before its levels (AUD-16); at most
        /// [`MAX_CUE_EFFECTS`](crate::MAX_CUE_EFFECTS). Absent in a file: none.
        #[serde(default, skip_serializing_if = "<[crate::Effect]>::is_empty")]
        effects: Effects,
    },
    /// Fades a target's levels (CT-10).
    Fade {
        target: Option<CueId>,
        duration: f64,
        /// Its rising and falling shapes and audio domain (QLab 5 manual pp. 198-199).
        curve: crate::fade_curve::FadeCueCurve,
        levels: FadeLevels,
        stop_target_when_done: bool,
        /// Whether the levels are where an Audio target ends or how far it moves. Absent in a
        /// file: absolute.
        #[serde(default)]
        mode: FadeMode,
        /// What it does to a Video target's picture (VID-05), read in `mode` as the levels are.
        /// Absent in a file: nothing.
        #[serde(default)]
        geometry: Box<crate::video_geometry::FadeGeometry>,
        /// Its 2D path (VID-05), followed instead of the curve while `path.on`. Absent in a
        /// file: the default line, off.
        #[serde(default)]
        path: Box<crate::fade_path::FadePath>,
        /// A cue (`target`) or an output patch (`target_patch`). The other one is kept, so
        /// switching back finds it again.
        #[serde(default, skip_serializing_if = "TargetType::is_cue")]
        target_type: TargetType,
        /// The patch it fades while `target_type` is `patch`; `None` = not set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_patch: Option<PatchId>,
        /// The levels it moves a patch target to.
        #[serde(default, skip_serializing_if = "PatchFadeLevels::is_empty")]
        patch_levels: Box<PatchFadeLevels>,
        /// What it does to an Audio or Video target's playback rate. Absent in a file: nothing.
        #[serde(default, skip_serializing_if = "FadeRate::is_default")]
        rate: Box<FadeRate>,
        /// What it does to its target's effects, each named by its id in the target: one that
        /// is on moves the target's to these parameters. Absent in a file: nothing. Boxed so a
        /// cue's kind stays small.
        #[serde(default, skip_serializing_if = "<[crate::Effect]>::is_empty")]
        effects: Box<Effects>,
        /// As `effects`, for the effects of a Video or Text target's picture (VID-10): each
        /// entry names the numbers it moves. Absent in a file: nothing.
        #[serde(default, skip_serializing_if = "<[crate::Effect]>::is_empty")]
        picture_effects: Box<Effects>,
    },
    Group {
        mode: GroupMode,
        /// How a playlist blends its children; boxed so a cue's kind stays small. Absent in a
        /// file: the default, off.
        #[serde(default, skip_serializing_if = "PlaylistCrossfade::is_default")]
        crossfade: Box<PlaylistCrossfade>,
        children: Vec<Cue>,
    },
    Start {
        target: Option<CueId>,
    },
    Stop {
        target: Option<CueId>,
    },
    Pause {
        target: Option<CueId>,
    },
    Load {
        target: Option<CueId>,
        /// Seconds into the target's timeline (pre-wait, then action), `-MAX_TIME` to
        /// [`MAX_TIME`]. Negative: that long before the target's end, or its start when the
        /// target is shorter or its length is unknown.
        load_to_time: f64,
    },
    Reset {
        target: Option<CueId>,
        /// As a Fade's: a cue, or an output patch whose levels a Fade changed.
        #[serde(default, skip_serializing_if = "TargetType::is_cue")]
        target_type: TargetType,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_patch: Option<PatchId>,
    },
    Devamp {
        target: Option<CueId>,
        start_next_cue: bool,
        stop_target_when_slice_ends: bool,
        /// Which loop it leaves (QLab 5's two Devamp modes, check D7). Since version 3.
        devamp_mode: DevampMode,
    },
    GoTo {
        target: Option<CueId>,
    },
    Arm {
        target: Option<CueId>,
    },
    Disarm {
        target: Option<CueId>,
    },
    /// Gives its target (a cue that acts on a cue, not a Fade) a temporary target when it runs
    /// (CT-18; QLab 5 manual p. 686): `new_target`, until that cue is reset, Reset All or the
    /// show is reopened. Never changes the model.
    Target {
        target: Option<CueId>,
        /// The cue the target acts on after this cue ran; `None` = not set (broken). Set by its
        /// number, which it must have.
        new_target: Option<CueId>,
    },
    Wait {
        duration: f64,
    },
    Memo,
    /// Sends an OSC message (CT-30): once, or with a duration again and again over it, as it is
    /// or with values faded in it (QLab 5 manual pp. 366-368).
    Network {
        destination: NetworkPatchId,
        address: String,
        args: Vec<OscArg>,
        /// Its duration, rate and fade, stored as fields of the kind.
        #[serde(flatten)]
        send: Box<crate::network_send::NetworkSend>,
    },
    /// Plays a video file or shows a still image on a stage (CT-03, VID-03; QLab 5 manual
    /// p. 209). A video's length comes from the file; a still shows until it is stopped, or for
    /// `duration` seconds when one is set.
    Video {
        /// `None` until a file is assigned.
        media: Option<MediaRef>,
        /// The stage it is drawn on; `None` is "none", and the cue is broken.
        stage: Option<StageId>,
        /// How long a still image shows, seconds (0 to [`MAX_TIME`]); `None` = until stopped.
        /// Not used by a video file, whose length is its own.
        duration: Option<f64>,
        /// How its picture sits on the stage (VID-04), stored as fields of the kind.
        #[serde(flatten)]
        geometry: VideoGeometry,
        /// Its trims, loops, fades and hold at end (VID-07), stored as fields of the kind.
        #[serde(flatten)]
        timing: Box<VideoTiming>,
        /// Its sound's patch, levels and audio track (VID-06), stored as fields of the kind.
        #[serde(flatten)]
        sound: Box<VideoSound>,
        /// Its blend mode and effects (VID-10), stored as fields of the kind.
        #[serde(flatten)]
        picture: Box<PictureLook>,
    },
    /// Draws styled text on a stage (CT-05; QLab 5 manual p. 222) as a picture made from the
    /// text: it sits on the stage as a Video cue's still does and stays until it is stopped.
    Text {
        /// The stage it is drawn on; `None` is "none", and the cue is broken.
        stage: Option<StageId>,
        /// How its picture sits on the stage, as a Video cue's (VID-04).
        #[serde(flatten)]
        geometry: VideoGeometry,
        /// Its text and style, stored as fields of the kind.
        #[serde(flatten)]
        style: Box<TextStyle>,
        /// Its blend mode and effects, as a Video cue's (VID-10).
        #[serde(flatten)]
        picture: Box<PictureLook>,
    },
    /// Sends linear timecode (LTC) as sound on one output of an audio patch (CT-33; QLab 5
    /// manual pp. 378-379), from `start_frame` until `end_frame` or until it is stopped. It has
    /// no levels or fades of its own. Frames are indices at `rate` ([`TimecodeRate`]).
    Timecode {
        patch: PatchId,
        /// 1-based output of `patch`; 0 is none chosen, and the cue is broken.
        channel: u16,
        rate: TimecodeRate,
        start_frame: u32,
        /// `None`: it runs until it is stopped. Never before `start_frame`.
        end_frame: Option<u32>,
    },
    /// Plays live audio from an input patch through the cue's levels and output patch (CT-02,
    /// AUD-20; QLab 5 manual pp. 186-188), until it is stopped or its duration ends.
    Mic {
        /// `None`: unpatched, and the cue is broken.
        input_patch: Option<crate::model::InputPatchId>,
        /// Input channels it takes, 1 to [`MAX_MIC_CHANNELS`](crate::MAX_MIC_CHANNELS).
        channels: u16,
        /// The first of them (1-based), 1 to [`MAX_INPUT_CHANNEL`](crate::MAX_INPUT_CHANNEL).
        first_channel: u16,
        /// `None`: unpatched, and the cue is broken.
        patch: Option<PatchId>,
        /// Seconds, 0 to [`MAX_TIME`]; 0 runs until stopped.
        duration: f64,
        levels: Box<CueLevels>,
        /// The effects its sound goes through, as an Audio cue's.
        #[serde(default, skip_serializing_if = "<[crate::Effect]>::is_empty")]
        effects: Effects,
    },
    /// Sends a MIDI voice message (a value faded over a duration for a fadeable command), a MIDI
    /// Show Control message or a SysEx message through a MIDI patch (CT-31; QLab 5 manual pp.
    /// 373-375).
    Midi {
        /// `None`: unpatched, and the cue is broken.
        patch: Option<crate::model::MidiPatchId>,
        /// Its message, stored as fields of the kind.
        #[serde(flatten)]
        message: Box<crate::midi::MidiCue>,
    },
}

/// The cue types, by the `type` tag they carry in a file (the keys a workspace's cue templates may have).
pub const CUE_TYPES: [&str; 21] = [
    "audio", "mic", "video", "text", "timecode", "group", "memo", "wait", "fade", "start", "stop",
    "pause", "load", "reset", "devamp", "go_to", "target", "arm", "disarm", "network", "midi",
];

impl CueKind {
    /// This kind's `type` tag, one of [`CUE_TYPES`].
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Audio { .. } => "audio",
            Self::Mic { .. } => "mic",
            Self::Video { .. } => "video",
            Self::Text { .. } => "text",
            Self::Timecode { .. } => "timecode",
            Self::Group { .. } => "group",
            Self::Memo => "memo",
            Self::Wait { .. } => "wait",
            Self::Fade { .. } => "fade",
            Self::Start { .. } => "start",
            Self::Stop { .. } => "stop",
            Self::Pause { .. } => "pause",
            Self::Load { .. } => "load",
            Self::Reset { .. } => "reset",
            Self::Devamp { .. } => "devamp",
            Self::GoTo { .. } => "go_to",
            Self::Target { .. } => "target",
            Self::Arm { .. } => "arm",
            Self::Disarm { .. } => "disarm",
            Self::Network { .. } => "network",
            Self::Midi { .. } => "midi",
        }
    }

    /// The media file of an Audio or Video cue, if it has one.
    pub fn media(&self) -> Option<&MediaRef> {
        match self {
            Self::Audio { media, .. } | Self::Video { media, .. } => media.as_ref(),
            _ => None,
        }
    }

    /// The levels of a cue that can sound: an Audio cue's, or a Video cue's (used when its
    /// file has an audio track).
    pub fn levels(&self) -> Option<&CueLevels> {
        match self {
            Self::Audio { levels, .. } | Self::Mic { levels, .. } => Some(levels),
            Self::Video { sound, .. } => Some(&sound.levels),
            _ => None,
        }
    }

    /// How fast its file plays: an Audio or Video cue's rate.
    pub fn playback_rate(&self) -> Option<f64> {
        match self {
            Self::Audio { rate, .. } => Some(*rate),
            Self::Video { timing, .. } => Some(timing.rate),
            _ => None,
        }
    }

    /// How its file plays: its rate, and whether the pitch stays as recorded.
    pub fn playback(&self) -> Option<Playback> {
        let keep_pitch = match self {
            Self::Audio { preserve_pitch, .. } => *preserve_pitch,
            Self::Video { timing, .. } => timing.preserve_pitch,
            _ => return None,
        };
        let rate = self.playback_rate()?;
        Some(Playback { rate, keep_pitch })
    }

    /// [`Self::levels`], to change.
    pub fn levels_mut(&mut self) -> Option<&mut CueLevels> {
        match self {
            Self::Audio { levels, .. } | Self::Mic { levels, .. } => Some(levels),
            Self::Video { sound, .. } => Some(&mut sound.levels),
            _ => None,
        }
    }

    /// The effects a kind holds: of its own sound (Audio, Mic and Video cues), or of its
    /// target's (a Fade cue).
    pub fn effects(&self) -> Option<&Effects> {
        match self {
            Self::Audio { effects, .. } | Self::Mic { effects, .. } => Some(effects),
            Self::Fade { effects, .. } => Some(effects),
            Self::Video { sound, .. } => Some(&sound.effects),
            _ => None,
        }
    }

    /// [`Self::effects`], to change.
    pub(crate) fn effects_mut(&mut self) -> Option<&mut Effects> {
        match self {
            Self::Audio { effects, .. } | Self::Mic { effects, .. } => Some(effects),
            Self::Fade { effects, .. } => Some(effects),
            Self::Video { sound, .. } => Some(&mut sound.effects),
            _ => None,
        }
    }

    /// The effects a kind holds for a picture: its own (Video and Text cues), or its target's
    /// (a Fade cue).
    pub fn picture_effects(&self) -> Option<&Effects> {
        match self {
            Self::Video { picture, .. } | Self::Text { picture, .. } => {
                Some(&picture.picture_effects)
            }
            Self::Fade {
                picture_effects, ..
            } => Some(picture_effects),
            _ => None,
        }
    }

    /// [`Self::picture_effects`], to change.
    pub(crate) fn picture_effects_mut(&mut self) -> Option<&mut Effects> {
        match self {
            Self::Video { picture, .. } | Self::Text { picture, .. } => {
                Some(&mut picture.picture_effects)
            }
            Self::Fade {
                picture_effects, ..
            } => Some(picture_effects),
            _ => None,
        }
    }

    /// The effects a kind holds for its sound or its picture (`list`): a cue's own, or in a Fade
    /// cue its target's.
    pub(crate) fn effects_in(&self, list: Medium) -> Option<&Effects> {
        match list {
            Medium::Sound => self.effects(),
            Medium::Picture => self.picture_effects(),
        }
    }

    /// The effects a cue of this kind plays or is drawn through itself: none for a Fade cue,
    /// whose lists are of its target's.
    pub(crate) fn own_effects(&self, list: Medium) -> Option<&Effects> {
        (!matches!(self, Self::Fade { .. }))
            .then(|| self.effects_in(list))
            .flatten()
    }

    /// How a Video or Text cue's picture blends and what it goes through.
    pub fn picture_look(&self) -> Option<&PictureLook> {
        match self {
            Self::Video { picture, .. } | Self::Text { picture, .. } => Some(picture),
            _ => None,
        }
    }

    /// The output patch a cue that can sound plays on: an Audio or Timecode cue's, or a Video
    /// or Mic cue's when it has one set.
    pub fn sound_patch(&self) -> Option<PatchId> {
        match self {
            Self::Audio { patch, .. } | Self::Timecode { patch, .. } => Some(*patch),
            Self::Video { sound, .. } => sound.patch,
            Self::Mic { patch, .. } => *patch,
            _ => None,
        }
    }

    /// Whether the kind plays a media file (Audio and Video cues), set or not.
    pub fn has_media(&self) -> bool {
        matches!(self, Self::Audio { .. } | Self::Video { .. })
    }
}

impl CueKind {
    /// Sets the target of a targeting kind. Returns `false`, changing nothing, for kinds that
    /// have no target.
    pub fn set_target(&mut self, new: Option<CueId>) -> bool {
        match self {
            Self::Fade { target, .. }
            | Self::Start { target }
            | Self::Stop { target, .. }
            | Self::Pause { target }
            | Self::Load { target, .. }
            | Self::Reset { target, .. }
            | Self::Devamp { target, .. }
            | Self::GoTo { target, .. }
            | Self::Arm { target }
            | Self::Disarm { target }
            | Self::Target { target, .. } => {
                *target = new;
                true
            }
            Self::Audio { .. }
            | Self::Mic { .. }
            | Self::Group { .. }
            | Self::Wait { .. }
            | Self::Memo
            | Self::Network { .. }
            | Self::Midi { .. }
            | Self::Video { .. }
            | Self::Text { .. }
            | Self::Timecode { .. } => false,
        }
    }

    /// Whether this kind has a target to set, even if none is set yet.
    pub fn has_target(&self) -> bool {
        !matches!(
            self,
            Self::Audio { .. }
                | Self::Mic { .. }
                | Self::Group { .. }
                | Self::Wait { .. }
                | Self::Memo
                | Self::Network { .. }
                | Self::Midi { .. }
                | Self::Video { .. }
                | Self::Text { .. }
                | Self::Timecode { .. }
        )
    }

    /// The cue target of a targeting kind, if one is set. `None` for a Fade or Reset aimed at a
    /// patch: the cue it keeps for switching back acts on nothing.
    pub fn target(&self) -> Option<CueId> {
        if self.target_type() == TargetType::Patch {
            return None;
        }
        self.cue_target()
    }

    /// What a Fade or Reset cue is aimed at; `cue` for every other kind.
    pub fn target_type(&self) -> TargetType {
        match self {
            Self::Fade { target_type, .. } | Self::Reset { target_type, .. } => *target_type,
            _ => TargetType::Cue,
        }
    }

    /// The patch a Fade or Reset cue aimed at a patch acts on, if one is set.
    pub fn target_patch(&self) -> Option<PatchId> {
        match self {
            Self::Fade {
                target_type: TargetType::Patch,
                target_patch,
                ..
            }
            | Self::Reset {
                target_type: TargetType::Patch,
                target_patch,
                ..
            } => *target_patch,
            _ => None,
        }
    }

    /// The cue a targeting kind holds, whatever its target type.
    pub fn cue_target(&self) -> Option<CueId> {
        match self {
            Self::Fade { target, .. }
            | Self::Start { target }
            | Self::Stop { target, .. }
            | Self::Pause { target }
            | Self::Load { target, .. }
            | Self::Reset { target, .. }
            | Self::Devamp { target, .. }
            | Self::GoTo { target, .. }
            | Self::Arm { target }
            | Self::Disarm { target }
            | Self::Target { target, .. } => *target,
            Self::Audio { .. }
            | Self::Mic { .. }
            | Self::Group { .. }
            | Self::Wait { .. }
            | Self::Memo
            | Self::Network { .. }
            | Self::Midi { .. }
            | Self::Video { .. }
            | Self::Text { .. }
            | Self::Timecode { .. } => None,
        }
    }

    /// A Target cue's new target, if one is set.
    pub fn new_target(&self) -> Option<CueId> {
        match self {
            Self::Target { new_target, .. } => *new_target,
            _ => None,
        }
    }
}
