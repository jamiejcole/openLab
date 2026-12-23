// SPDX-License-Identifier: GPL-3.0-or-later

//! What a cue list or cart keeps of its own beside its cues (CL-01, CL-04, CUE-09; QLab 5 manual
//! pp. 133-137): the Basics fields a list has and its triggers with the options beside them. The
//! fields are a cue's fields: an edit and a load judge them as a cue's, through a stand-in cue
//! ([`ListSettings::as_cue`]), so the two cannot differ.

use serde::{Deserialize, Serialize};

use crate::collab::on_release_only_stops;
use crate::command::blank_cue;
use crate::cue::{
    Cue, CueColor, CueKind, DuckOthers, FadeAndStopOthers, Hotkey, SecondTrigger, Triggers,
};
use crate::model::{CueId, CueListId, Workspace};
use crate::video_text::TextRun;

/// A cue list's or cart's own settings. Every key is optional in a file; absent, a new list's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListSettings {
    pub notes: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes_runs: Vec<TextRun>,
    pub color: CueColor,
    pub flagged: bool,
    /// A disarmed list is not started by its triggers or a start of it. GO on it is not a start
    /// of the list and works as ever, and so do the triggers of its cues.
    pub armed: bool,
    /// Each GO on the list loads the cue it leaves standing by, as that cue's own `auto_load`
    /// would. A cart, which has none standing by, only keeps it.
    pub auto_load: bool,
    /// What starts the list: for a cue list a GO on it, for a cart a load of all its cues. The
    /// timecode one counts the list's own incoming timecode.
    pub triggers: Triggers,
    /// What a start of the list does while a cue of it is running (`nothing`: starts it all the
    /// same, as a second GO does).
    pub second_trigger: SecondTrigger,
    pub second_trigger_on_release: bool,
    /// A start of the list that plays something fades out and stops the cues of every other list, whatever the scope.
    pub fade_and_stop_others: FadeAndStopOthers,
    /// From such a start until none of its cues is active, the audio cues of every other
    /// list are ducked or boosted.
    pub duck_others: DuckOthers,
}

impl Default for ListSettings {
    fn default() -> Self {
        Self::from_cue(blank_cue(CueId(uuid::Uuid::nil())))
    }
}

impl ListSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Whether letting go of the list's trigger can only end its cues, or let them leave their
    /// loops: as [`crate::release_only_stops`] says of a cue.
    pub fn release_only_stops(&self) -> bool {
        let option = self.second_trigger.effective(&CueKind::Memo);
        on_release_only_stops(self.second_trigger_on_release, option)
    }

    /// The settings on a cue that does nothing else, its id the list's, to be judged or edited as
    /// a cue's are.
    pub(crate) fn as_cue(&self, list: CueListId) -> Cue {
        Cue {
            notes: self.notes.clone(),
            notes_runs: self.notes_runs.clone(),
            color: self.color,
            flagged: self.flagged,
            armed: self.armed,
            auto_load: self.auto_load,
            triggers: self.triggers.clone(),
            second_trigger: self.second_trigger,
            second_trigger_on_release: self.second_trigger_on_release,
            fade_and_stop_others: self.fade_and_stop_others,
            duck_others: self.duck_others,
            ..blank_cue(CueId(list.0))
        }
    }

    /// The settings of a stand-in cue ([`Self::as_cue`]).
    pub(crate) fn from_cue(cue: Cue) -> Self {
        Self {
            notes: cue.notes,
            notes_runs: cue.notes_runs,
            color: cue.color,
            flagged: cue.flagged,
            armed: cue.armed,
            auto_load: cue.auto_load,
            triggers: cue.triggers,
            second_trigger: cue.second_trigger,
            second_trigger_on_release: cue.second_trigger_on_release,
            fade_and_stop_others: cue.fade_and_stop_others,
            duck_others: cue.duck_others,
        }
    }
}

impl Workspace {
    /// Every cue list and cart whose enabled hotkey is `hotkey`, in order; as for
    /// [`Workspace::cues_with_hotkey`], none when the key is one of the workspace's own.
    pub fn lists_with_hotkey(&self, hotkey: &Hotkey) -> Vec<CueListId> {
        if self.settings.hotkeys.action_of(hotkey).is_some() {
            return Vec::new();
        }
        self.cue_lists
            .iter()
            .filter(|l| l.settings.triggers.active_hotkey() == Some(hotkey))
            .map(|l| l.id)
            .collect()
    }
}
