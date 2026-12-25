// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading a QLab 5 workspace file (`.qlab5`) into a new openLab workspace. Bytes in, workspace
//! and report out: the file is an Apple keyed archive whose cue lists are a second keyed
//! archive held in it as data ([`plist`], [`archive`]). QLab's own class and field names are
//! used here as the file stores them. Any input is either read or refused with a [`QlabError`]:
//! never a panic, never unbounded work or memory ([`MAX_QLAB_FILE_BYTES`], [`plist::MAX_WORK`],
//! [`MAX_QLAB_CUES`], [`MAX_QLAB_PATCHES`], [`MAX_QLAB_LISTS`], [`archive::MAX_ARCHIVES`],
//! [`archive::MAX_ITEMS`], [`plist::MAX_STRING_BYTES`]), and never a workspace too large to save
//! or a report too large to send.

mod archive;
mod convert;
mod plist;
mod report;

use std::collections::HashSet;

use uuid::Uuid;

use crate::cue::{CueKind, MediaRef};
use crate::model::{CueId, CueList, CueListId, PatchId, RouteId, Workspace};
use crate::validate::{ValidationIssue, repair};

pub use report::*;

/// Largest QLab file read, bytes (the show-file limit).
pub const MAX_QLAB_FILE_BYTES: usize = crate::show_file::MAX_SHOW_FILE_BYTES;
/// Most cues one QLab file may hold (lists and carts not counted).
pub const MAX_QLAB_CUES: usize = 20_000;
/// Most audio patches, and most network patches, one QLab file may hold.
pub const MAX_QLAB_PATCHES: usize = 64;
/// Most cue lists and carts one QLab file may hold.
pub const MAX_QLAB_LISTS: usize = 256;
/// The QLab major version this reader knows.
pub const QLAB_MAJOR: u32 = 5;

/// Why a file was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QlabError {
    #[error("not a property list")]
    NotPlist,
    #[error("not a keyed archive")]
    NotKeyedArchive,
    #[error("not a QLab workspace")]
    NotQlab,
    #[error("saved by QLab {0}; only QLab 5 workspaces can be read")]
    TooOld(String),
    #[error("needs QLab {0} or later, newer than openLab can read")]
    TooNew(String),
    #[error("the file is damaged ({0})")]
    Damaged(&'static str),
    #[error("the file is too large ({0})")]
    TooLarge(&'static str),
    #[error("the file is too complex to read")]
    TooComplex,
}

/// A media file as QLab stored it: relative to the `.qlab5` file's folder, and where it was
/// when last saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QlabFile {
    pub relative: Option<String>,
    pub last_known: Option<String>,
}

/// What an unsupported cue was converted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placeholder {
    /// A red Memo cue.
    Cue(CueId),
}

/// One unsupported cue and its placeholder in the converted workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QlabPlaceholder {
    pub qlab_id: String,
    pub at: Placeholder,
}

/// A QLab workspace converted, before the operator's choices.
#[derive(Clone, Debug)]
pub struct QlabImport {
    /// Every unsupported cue as a placeholder; targets resolved; not yet repaired.
    pub workspace: Workspace,
    pub report: QlabReport,
    pub placeholders: Vec<QlabPlaceholder>,
    /// QLab audio patch id to the new patch.
    pub patches: Vec<(String, PatchId)>,
    /// QLab video output route id to the new route.
    pub routes: Vec<(String, RouteId)>,
    /// QLab cue id to the new cue, for every cue converted (placeholders included).
    pub cues: Vec<(String, CueId)>,
}

/// Converts a QLab 5 workspace file. `ids` gives each new id (core draws no randomness);
/// `media` turns a QLab file reference into the cue's media reference (the engine looks for
/// the file; core does no I/O).
pub fn read_qlab(
    bytes: &[u8],
    ids: &mut dyn FnMut() -> Uuid,
    media: &mut dyn FnMut(&QlabFile) -> Option<MediaRef>,
) -> Result<QlabImport, QlabError> {
    if bytes.len() > MAX_QLAB_FILE_BYTES {
        return Err(QlabError::TooLarge("file"));
    }
    let mut import = convert::convert(bytes, ids, media)?;
    // Every placeholder is still in the workspace: whatever the operator deletes only makes it
    // smaller.
    let frame = crate::protocol::MAX_SERVER_FRAME_BYTES - ENVELOPE;
    if !fits(&import.report, frame) {
        // A file is not refused for what is said of effects and blend modes that are not kept.
        let report = &mut import.report;
        let all = report.notes.len();
        (report.notes).retain(|n| !matches!(n.kind, QlabNoteKind::Effects | QlabNoteKind::Video));
        let left_out = u32::try_from(all - report.notes.len()).unwrap_or(u32::MAX);
        report.notes_omitted = report.notes_omitted.saturating_add(left_out);
    }
    if !fits(&import.report, frame) {
        return Err(QlabError::TooLarge("report"));
    }
    // The workspace is sent to the app in a snapshot: it must fit one (its show file then fits
    // too, compact if not pretty).
    if crate::weight::workspace_weight(&import.workspace, crate::weight::MAX_WORKSPACE_WEIGHT)
        .is_none()
    {
        return Err(QlabError::TooLarge("workspace"));
    }
    Ok(import)
}

/// Room left for what surrounds a report in its message.
const ENVELOPE: usize = 4096;

/// Whether `value` as compact JSON is at most `limit` bytes.
fn fits(value: &impl serde::Serialize, limit: usize) -> bool {
    crate::weight::json_len(value, false, limit).is_some()
}

impl QlabImport {
    /// Applies the operator's choices (`others` for an unsupported cue not named), then repairs
    /// the workspace as a load does. `list` is the id of an empty cue list, used
    /// only if the file has no list that is not a cart. The repairs are the load warnings.
    pub fn finish(
        mut self,
        choices: &[QlabCueChoice],
        others: QlabCueAction,
        list: CueListId,
    ) -> (Workspace, Vec<ValidationIssue>) {
        apply_qlab_choices(
            &mut self.workspace,
            &self.placeholders,
            choices,
            others,
            list,
        );
        let warnings = repair(&mut self.workspace);
        (self.workspace, warnings)
    }
}

/// Deletes the placeholders the operator chose to delete (`others`: what becomes of those
/// `choices` does not name): a cue (a group keeps its other children). A target that named a
/// deleted cue becomes none. The workspace keeps at least one cue list that is not a cart (an
/// empty one with id `list`, first). Returns the cues deleted.
pub fn apply_qlab_choices(
    workspace: &mut Workspace,
    placeholders: &[QlabPlaceholder],
    choices: &[QlabCueChoice],
    others: QlabCueAction,
    list: CueListId,
) -> Vec<CueId> {
    let action = |qlab: &str| {
        choices
            .iter()
            .find(|c| c.qlab_id == qlab)
            .map_or(others, |c| c.action)
    };
    let cues: HashSet<CueId> = placeholders
        .iter()
        .filter(|p| action(&p.qlab_id) == QlabCueAction::Delete)
        .map(|p| match p.at {
            Placeholder::Cue(id) => id,
        })
        .collect();
    let mut removed = Vec::new();
    for l in &mut workspace.cue_lists {
        remove_cues(&mut l.cues, &cues, &mut removed);
    }
    if workspace.cue_lists.iter().all(CueList::is_cart) {
        workspace.cue_lists.insert(
            0,
            CueList {
                number: None,
                id: list,
                name: "Main Cue List".to_owned(),
                cues: Vec::new(),
                timecode: Default::default(),
                cart: None,
                settings: Default::default(),
            },
        );
    }
    let gone: HashSet<CueId> = removed.iter().copied().collect();
    let mut stack: Vec<&mut Vec<crate::Cue>> = workspace
        .cue_lists
        .iter_mut()
        .map(|l| &mut l.cues)
        .collect();
    while let Some(cues) = stack.pop() {
        for cue in cues.iter_mut() {
            if cue.kind.target().is_some_and(|t| gone.contains(&t)) {
                cue.kind.set_target(None);
            }
            if let CueKind::Target { new_target, .. } = &mut cue.kind
                && new_target.is_some_and(|t| gone.contains(&t))
            {
                *new_target = None;
            }
            if let CueKind::Group { children, .. } = &mut cue.kind {
                stack.push(children);
            }
        }
    }
    removed
}

/// Removes the cues in `ids` from `cues` at any depth (iteratively), recording every cue
/// removed with what was inside it.
fn remove_cues(cues: &mut Vec<crate::Cue>, ids: &HashSet<CueId>, removed: &mut Vec<CueId>) {
    let mut stack: Vec<&mut Vec<crate::Cue>> = vec![cues];
    while let Some(level) = stack.pop() {
        for cue in level.iter().filter(|c| ids.contains(&c.id)) {
            removed.push(cue.id);
            removed.extend(crate::tree::descendants(cue.children()).map(|c| c.id));
        }
        level.retain(|c| !ids.contains(&c.id));
        for cue in level.iter_mut() {
            if let CueKind::Group { children, .. } = &mut cue.kind {
                stack.push(children);
            }
        }
    }
}
