// SPDX-License-Identifier: GPL-3.0-or-later

//! Custom OSC addresses for workspace actions (QLab 5, Workspace Settings, Controls, OSC; manual
//! pp. 102-104, 350): for a device that cannot send the OSC dictionary's own messages, each
//! action may have one address of the user's, which runs the action as the dictionary's address
//! for it does. Pure data and its rules; the engine's OSC layer does the matching.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Longest custom address, bytes.
pub const MAX_OSC_CONTROL_ADDRESS_BYTES: usize = 255;
/// Most `/`-separated parts in a custom address: the OSC layer reads no longer address.
pub const MAX_OSC_CONTROL_ADDRESS_PARTS: usize = 8;

/// The single-word addresses of the OSC dictionary the engine answers (`/go`, `/panic`, ...). A
/// custom address may not be one of them, so it never changes what a dictionary address does.
pub const OSC_DICTIONARY_WORDS: &[&str] = &[
    "connect",
    "updates",
    "listen",
    "ignore",
    "udpReplyPort",
    "version",
    "workspaces",
    "thump",
    "basePath",
    "doubleGoWindowRemaining",
    "currentCueList",
    "currentCueListID",
    "go",
    "stop",
    "hardStop",
    "panic",
    "panicInTime",
    "pause",
    "resume",
    "reset",
    "new",
    "renumber",
    "undo",
    "redo",
    "save",
    "showMode",
    "toggleEditShowMode",
    "liveFadePreview",
    "toggleLiveFadePreview",
    "auditionGo",
    "alwaysAudition",
    "auditionMonitors",
    "toggleAuditionMonitors",
    "runningCues",
    "runningOrPausedCues",
    "selectedCues",
    "cueLists",
    "playheadID",
    "playheadId",
];

/// The dictionary's addresses of more than one part, by first part and part count
/// (`/playhead/{target}`, `/select/{target}`, `/cue/{number}/{verb}`, `/cue_id/{id}/{verb}`,
/// `/overrides/{name}`, `/go/{number}`, `/auditionGo/{number}`, the `/toggle` of a switch, `/+` and `/-`, the short
/// forms of the lists of cues, `/listen/...` and `/ignore/...`, and `/move/{id}`, `/delete/{number}` and
/// `/delete_id/{id}`).
pub const OSC_DICTIONARY_SHAPES: &[(&str, usize)] = &[
    ("playhead", 2),
    ("playheadID", 2),
    ("playbackPosition", 2),
    ("playbackPositionID", 2),
    ("currentCueListID", 2),
    ("select", 2),
    ("select_id", 2),
    ("cue", 3),
    ("cue_id", 3),
    ("runningCues", 2),
    ("runningCues", 3),
    ("runningOrPausedCues", 2),
    ("runningOrPausedCues", 3),
    ("selectedCues", 2),
    ("selectedCues", 3),
    ("cueLists", 2),
    ("cueLists", 3),
    ("overrides", 2),
    ("go", 2),
    ("auditionGo", 2),
    ("alwaysAudition", 2),
    ("auditionMonitors", 2),
    ("listen", 2),
    ("listen", 3),
    ("listen", 4),
    ("ignore", 2),
    ("ignore", 3),
    ("ignore", 4),
    ("move", 2),
    ("delete", 2),
    ("delete_id", 2),
];

/// The words after `/cue/{number}/` and `/cue_id/{id}/` that have words or numbers after them in their
/// turn (`/cue/1/children/shallow`): any address that goes on from one is the dictionary's.
pub const OSC_DICTIONARY_DEEP_CUE_WORDS: &[&str] = &[
    "children",
    "colorName",
    "level",
    "sliderLevel",
    "translation",
    "scale",
    "playhead",
    "playheadID",
    "playbackPosition",
    "playbackPositionID",
    "playlist",
];

/// The words after `/cue/{number}/` of what has a value of the moment, which `/live` last reads and sets, but
/// for the [`OSC_DICTIONARY_DEEP_CUE_WORDS`].
pub const OSC_DICTIONARY_LIVE_CUE_WORDS: &[&str] = &["levels", "sliderLevels", "rate", "opacity"];

/// The words after `/cue/{number}/` that are a switch, which `/toggle` after them flips.
pub const OSC_DICTIONARY_SWITCHES: &[&str] = &[
    "armed",
    "flagged",
    "fillStage",
    "smooth",
    "preserveAspectRatio",
    "pathSmooth",
    "preservePitch",
    "infiniteLoop",
    "playlist/doCrossfade",
    "playlist/doLoop",
    "playlist/doShuffle",
];

/// A workspace action a custom OSC address or a workspace MIDI control can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OscControlAction {
    Go,
    /// GO with the cues sent to the audition outputs (PB-09).
    AuditionGo,
    PreviewSelected,
    /// Preview Selected on the audition outputs.
    AuditionPreview,
    /// Load the selected cue (the playhead's: OSC has no other selection).
    LoadSelected,
    PanicSelected,
    PauseResumeSelected,
    PlayheadPrevious,
    PlayheadNext,
    /// The playhead one cue sequence up, as MSC SEQUENCE-.
    PlayheadPreviousSequence,
    /// The playhead one cue sequence down, as MSC SEQUENCE+.
    PlayheadNextSequence,
    PanicAll,
    PauseAll,
    ResumeAll,
    ResetAll,
}

impl OscControlAction {
    /// Every action, in the order the settings page lists them.
    pub const ALL: [Self; 15] = [
        Self::Go,
        Self::AuditionGo,
        Self::PreviewSelected,
        Self::AuditionPreview,
        Self::LoadSelected,
        Self::PanicSelected,
        Self::PauseResumeSelected,
        Self::PlayheadPrevious,
        Self::PlayheadNext,
        Self::PlayheadPreviousSequence,
        Self::PlayheadNextSequence,
        Self::PanicAll,
        Self::PauseAll,
        Self::ResumeAll,
        Self::ResetAll,
    ];

    /// The show-file path of its address, for warnings.
    pub fn field(self) -> &'static str {
        match self {
            Self::Go => "settings.osc_controls.go",
            Self::PreviewSelected => "settings.osc_controls.preview_selected",
            Self::AuditionGo => "settings.osc_controls.audition_go",
            Self::AuditionPreview => "settings.osc_controls.audition_preview",
            Self::LoadSelected => "settings.osc_controls.load_selected",
            Self::PanicSelected => "settings.osc_controls.panic_selected",
            Self::PauseResumeSelected => "settings.osc_controls.pause_resume_selected",
            Self::PlayheadPrevious => "settings.osc_controls.playhead_previous",
            Self::PlayheadNext => "settings.osc_controls.playhead_next",
            Self::PlayheadPreviousSequence => "settings.osc_controls.playhead_previous_sequence",
            Self::PlayheadNextSequence => "settings.osc_controls.playhead_next_sequence",
            Self::PanicAll => "settings.osc_controls.panic_all",
            Self::PauseAll => "settings.osc_controls.pause_all",
            Self::ResumeAll => "settings.osc_controls.resume_all",
            Self::ResetAll => "settings.osc_controls.reset_all",
        }
    }

    /// The action as the settings page names it, for refusals and warnings.
    pub fn words(self) -> &'static str {
        match self {
            Self::Go => "GO",
            Self::PreviewSelected => "Preview Selected",
            Self::AuditionGo => "Audition GO",
            Self::AuditionPreview => "Audition Preview",
            Self::LoadSelected => "Load",
            Self::PanicSelected => "Panic Selected",
            Self::PauseResumeSelected => "Pause or Resume Selected",
            Self::PlayheadPrevious => "Playhead Previous",
            Self::PlayheadNext => "Playhead Next",
            Self::PlayheadPreviousSequence => "Playhead Previous Sequence",
            Self::PlayheadNextSequence => "Playhead Next Sequence",
            Self::PanicAll => "Panic All",
            Self::PauseAll => "Pause All",
            Self::ResumeAll => "Resume All",
            Self::ResetAll => "Reset All",
        }
    }
}

/// Each action's custom address (`settings.osc_controls`); `None`: none. Absent in a file: none
/// at all. An unknown key in the object is ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OscControls {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_selected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_selected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panic_selected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_resume_selected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead_previous: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead_next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead_previous_sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playhead_next_sequence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panic_all: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_all: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_all: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_all: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audition_go: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audition_preview: Option<String>,
}

impl OscControls {
    /// `action`'s address.
    pub fn get(&self, action: OscControlAction) -> Option<&str> {
        self.slot(action).as_deref()
    }

    fn slot(&self, action: OscControlAction) -> &Option<String> {
        match action {
            OscControlAction::Go => &self.go,
            OscControlAction::PreviewSelected => &self.preview_selected,
            OscControlAction::LoadSelected => &self.load_selected,
            OscControlAction::PanicSelected => &self.panic_selected,
            OscControlAction::PauseResumeSelected => &self.pause_resume_selected,
            OscControlAction::PlayheadPrevious => &self.playhead_previous,
            OscControlAction::PlayheadNext => &self.playhead_next,
            OscControlAction::PlayheadPreviousSequence => &self.playhead_previous_sequence,
            OscControlAction::PlayheadNextSequence => &self.playhead_next_sequence,
            OscControlAction::PanicAll => &self.panic_all,
            OscControlAction::PauseAll => &self.pause_all,
            OscControlAction::ResumeAll => &self.resume_all,
            OscControlAction::ResetAll => &self.reset_all,
            OscControlAction::AuditionGo => &self.audition_go,
            OscControlAction::AuditionPreview => &self.audition_preview,
        }
    }

    /// `action`'s address, to set.
    pub fn slot_mut(&mut self, action: OscControlAction) -> &mut Option<String> {
        match action {
            OscControlAction::Go => &mut self.go,
            OscControlAction::PreviewSelected => &mut self.preview_selected,
            OscControlAction::LoadSelected => &mut self.load_selected,
            OscControlAction::PanicSelected => &mut self.panic_selected,
            OscControlAction::PauseResumeSelected => &mut self.pause_resume_selected,
            OscControlAction::PlayheadPrevious => &mut self.playhead_previous,
            OscControlAction::PlayheadNext => &mut self.playhead_next,
            OscControlAction::PlayheadPreviousSequence => &mut self.playhead_previous_sequence,
            OscControlAction::PlayheadNextSequence => &mut self.playhead_next_sequence,
            OscControlAction::PanicAll => &mut self.panic_all,
            OscControlAction::PauseAll => &mut self.pause_all,
            OscControlAction::ResumeAll => &mut self.resume_all,
            OscControlAction::ResetAll => &mut self.reset_all,
            OscControlAction::AuditionGo => &mut self.audition_go,
            OscControlAction::AuditionPreview => &mut self.audition_preview,
        }
    }

    /// The action whose address is exactly `address` (case-sensitive, as every OSC address).
    pub fn action_of(&self, address: &str) -> Option<OscControlAction> {
        OscControlAction::ALL
            .into_iter()
            .find(|a| self.get(*a) == Some(address))
    }

    /// Whether no action has an address.
    pub fn is_empty(&self) -> bool {
        OscControlAction::ALL
            .into_iter()
            .all(|a| self.get(a).is_none())
    }
}

/// Why an address cannot be a custom address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OscAddressProblem {
    Empty,
    NoLeadingSlash,
    /// A space, a character OSC reserves (`#*,?[]{}`), or a control character.
    BadCharacter(char),
    TooLong,
    /// Two slashes in a row, or a slash at the end.
    EmptyPart,
    TooManyParts,
    /// One of the OSC dictionary's addresses (or under its `/workspace/` prefix).
    Dictionary,
    /// Another action already has it.
    TakenBy(OscControlAction),
}

impl fmt::Display for OscAddressProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("the address is empty"),
            Self::NoLeadingSlash => f.write_str("an OSC address starts with a slash (/)"),
            Self::BadCharacter(' ') => f.write_str("an OSC address cannot hold a space"),
            Self::BadCharacter(c) if c.is_control() => {
                f.write_str("an OSC address cannot hold a control character")
            }
            Self::BadCharacter(c) => write!(f, "an OSC address cannot hold the character {c}"),
            Self::TooLong => write!(
                f,
                "the address is longer than {MAX_OSC_CONTROL_ADDRESS_BYTES} bytes"
            ),
            Self::EmptyPart => {
                f.write_str("the address has two slashes in a row or ends with a slash")
            }
            Self::TooManyParts => write!(
                f,
                "the address has more than {MAX_OSC_CONTROL_ADDRESS_PARTS} parts"
            ),
            Self::Dictionary => f.write_str("the address is taken by the OSC dictionary"),
            Self::TakenBy(action) => {
                write!(f, "the address is already the {} address", action.words())
            }
        }
    }
}

/// What is wrong with `address` as a custom address on its own (not counting other actions').
pub fn osc_address_problem(address: &str) -> Option<OscAddressProblem> {
    if address.is_empty() {
        return Some(OscAddressProblem::Empty);
    }
    if address.len() > MAX_OSC_CONTROL_ADDRESS_BYTES {
        return Some(OscAddressProblem::TooLong);
    }
    let Some(path) = address.strip_prefix('/') else {
        return Some(OscAddressProblem::NoLeadingSlash);
    };
    if let Some(c) = address.chars().find(|c| {
        matches!(c, ' ' | '#' | '*' | ',' | '?' | '[' | ']' | '{' | '}') || c.is_control()
    }) {
        return Some(OscAddressProblem::BadCharacter(c));
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Some(OscAddressProblem::EmptyPart);
    }
    if parts.len() > MAX_OSC_CONTROL_ADDRESS_PARTS {
        return Some(OscAddressProblem::TooManyParts);
    }
    let dictionary = match parts.as_slice() {
        ["workspace", ..] => true,
        [word] => OSC_DICTIONARY_WORDS.contains(word),
        ["cue" | "cue_id", _, word, "toggle"] if OSC_DICTIONARY_SWITCHES.contains(word) => true,
        // A step up or down, with how far as the last part or not.
        ["cue" | "cue_id", _, _, "+" | "-"] | ["cue" | "cue_id", _, _, "+" | "-", _] => true,
        ["cue" | "cue_id", _, word, "live"] | ["cue" | "cue_id", _, word, "+" | "-", _, "live"]
            if OSC_DICTIONARY_LIVE_CUE_WORDS.contains(word) =>
        {
            true
        }
        ["cue" | "cue_id", _, word, _, ..] => OSC_DICTIONARY_DEEP_CUE_WORDS.contains(word),
        [head, ..] => OSC_DICTIONARY_SHAPES.contains(&(*head, parts.len())),
        [] => false,
    };
    dictionary.then_some(OscAddressProblem::Dictionary)
}

/// The rules of an edit that gives `action` the address `address` in `controls` (the addresses
/// before the edit): valid on its own and no other action's.
pub fn check_osc_control(
    controls: &OscControls,
    action: OscControlAction,
    address: &str,
) -> Result<(), OscAddressProblem> {
    if let Some(problem) = osc_address_problem(address) {
        return Err(problem);
    }
    match controls.action_of(address) {
        Some(other) if other != action => Err(OscAddressProblem::TakenBy(other)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_judged_by_the_documented_rules() {
        for good in [
            "/my/go",
            "/btn/7",
            "/GO",
            "/a/b/c/d/e/f/g/h",
            "/cue/1",
            "/cue/1/x/y",
            "/cue/1/flagged/on",
            "/cue/1/name/toggle",
            "/btn/+",
            "/cue/1/name/live",
        ] {
            assert_eq!(osc_address_problem(good), None, "{good}");
        }
        let long = format!("/{}", "a".repeat(MAX_OSC_CONTROL_ADDRESS_BYTES));
        for (bad, problem) in [
            ("", OscAddressProblem::Empty),
            ("my/go", OscAddressProblem::NoLeadingSlash),
            ("/my go", OscAddressProblem::BadCharacter(' ')),
            ("/my#go", OscAddressProblem::BadCharacter('#')),
            ("/my/*", OscAddressProblem::BadCharacter('*')),
            ("/a,b", OscAddressProblem::BadCharacter(',')),
            ("/a?", OscAddressProblem::BadCharacter('?')),
            ("/[a]", OscAddressProblem::BadCharacter('[')),
            ("/a]", OscAddressProblem::BadCharacter(']')),
            ("/{a}", OscAddressProblem::BadCharacter('{')),
            ("/a}", OscAddressProblem::BadCharacter('}')),
            ("/a\tb", OscAddressProblem::BadCharacter('\t')),
            (long.as_str(), OscAddressProblem::TooLong),
            ("/", OscAddressProblem::EmptyPart),
            ("/a//b", OscAddressProblem::EmptyPart),
            ("/a/", OscAddressProblem::EmptyPart),
            ("/a/b/c/d/e/f/g/h/i", OscAddressProblem::TooManyParts),
            ("/go", OscAddressProblem::Dictionary),
            ("/panic", OscAddressProblem::Dictionary),
            ("/playhead/next", OscAddressProblem::Dictionary),
            ("/cue/1/start", OscAddressProblem::Dictionary),
            ("/cue_id/x/y", OscAddressProblem::Dictionary),
            ("/thump", OscAddressProblem::Dictionary),
            ("/panicInTime", OscAddressProblem::Dictionary),
            ("/go/1", OscAddressProblem::Dictionary),
            ("/cueLists/uniqueIDs/shallow", OscAddressProblem::Dictionary),
            ("/cue/1/playhead/next", OscAddressProblem::Dictionary),
            ("/cue/1/flagged/toggle", OscAddressProblem::Dictionary),
            ("/cue/1/preWait/+", OscAddressProblem::Dictionary),
            ("/cue_id/x/rate/-/0.5", OscAddressProblem::Dictionary),
            ("/cue/1/level/0/1/+/2", OscAddressProblem::Dictionary),
            ("/cue/1/level/0/1/live", OscAddressProblem::Dictionary),
            ("/cue/1/levels/live", OscAddressProblem::Dictionary),
            (
                "/cue_id/x/opacity/+/0.1/live",
                OscAddressProblem::Dictionary,
            ),
            ("/cue/1/rate/-/live", OscAddressProblem::Dictionary),
            ("/workspace/x/go", OscAddressProblem::Dictionary),
        ] {
            assert_eq!(osc_address_problem(bad), Some(problem), "{bad:?}");
        }
        // 255 bytes is the most.
        let most = format!("/{}", "a".repeat(MAX_OSC_CONTROL_ADDRESS_BYTES - 1));
        assert_eq!(osc_address_problem(&most), None);
    }

    #[test]
    fn a_second_action_cannot_take_an_address_another_has() {
        let mut controls = OscControls::default();
        *controls.slot_mut(OscControlAction::Go) = Some("/my/go".into());
        assert_eq!(
            check_osc_control(&controls, OscControlAction::PanicAll, "/my/go"),
            Err(OscAddressProblem::TakenBy(OscControlAction::Go))
        );
        assert_eq!(
            check_osc_control(&controls, OscControlAction::Go, "/my/go"),
            Ok(())
        );
        assert_eq!(
            OscAddressProblem::TakenBy(OscControlAction::Go).to_string(),
            "the address is already the GO address"
        );
        assert_eq!(controls.action_of("/my/go"), Some(OscControlAction::Go));
        assert_eq!(controls.action_of("/My/go"), None);
    }

    #[test]
    fn every_action_has_its_own_field() {
        let mut controls = OscControls::default();
        for (i, action) in OscControlAction::ALL.into_iter().enumerate() {
            *controls.slot_mut(action) = Some(format!("/a/{i}"));
        }
        for (i, action) in OscControlAction::ALL.into_iter().enumerate() {
            assert_eq!(controls.get(action), Some(format!("/a/{i}").as_str()));
            let field = action
                .field()
                .strip_prefix("settings.osc_controls.")
                .unwrap();
            let json = serde_json::to_value(&controls).unwrap();
            assert_eq!(json[field], format!("/a/{i}"));
        }
    }
}
