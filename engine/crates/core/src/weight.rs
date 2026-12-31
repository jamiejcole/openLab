// SPDX-License-Identifier: GPL-3.0-or-later

//! How much of a server frame a workspace's snapshot takes: its weight. A workspace whose
//! snapshot is longer than [`MAX_SERVER_FRAME_BYTES`] cannot be sent, so no app could connect
//! to it. Every state the engine accepts stays within [`MAX_WORKSPACE_WEIGHT`]: a show file
//! over it is refused on load, and an edit, paste, undo or redo that would take the workspace
//! over it is refused and changes nothing ([`crate::History::execute_within`]).
//!
//! The weight is the workspace as compact JSON, plus room for what a snapshot says about each
//! cue, patch and list beside it, at its longest ([`cue_room`], [`WEIGHT_PER_PATCH`],
//! [`WEIGHT_PER_LIST`]): the text it says is cut at its source ([`MAX_PROBLEM_TEXT`],
//! [`MAX_NOTICE_TEXT`]) so that room is a bound, and a core test fills every runtime table at
//! its longest for every kind of cue to prove it. A [`Weight`]
//! keeps an upper bound per document, raised by what each edit adds, so an edit costs what it
//! touches; the whole workspace is counted again only when the bound passes the limit.

use std::collections::BTreeSet;
use std::io;

use serde::Serialize;

use crate::changes::{Footprint, Touched};
use crate::command::{Command, CommandError, Inverse};
use crate::cue::{Cue, CueKind};
use crate::model::{CueId, CueList, Workspace};
use crate::protocol::{MAX_NOTICE_TEXT, MAX_PROBLEM_TEXT, MAX_SERVER_FRAME_BYTES};
use crate::tree::descendants;

/// Room a snapshot gives what does not grow with the cues and patches: the document state, the
/// envelope and the notices about the workspace as a whole. Their count is bounded (at most
/// [`MAX_NOTICES_OF_A_KIND`] about media files and about the show file's repairs, one about
/// each stage, volume and output device of the machine and its faults), and each is at most
/// [`MAX_NOTICE_TEXT`] of message and device name.
pub const SNAPSHOT_RESERVE: usize = 2 * 1024 * 1024;

/// The most a workspace may weigh: the snapshot carrying it fits in one server frame.
pub const MAX_WORKSPACE_WEIGHT: usize = MAX_SERVER_FRAME_BYTES - SNAPSHOT_RESERVE;

/// Most notices of one kind about media files (damaged, too large to preload, failed to
/// preload) or about the show file's repairs that a workspace lists; one more says how many
/// others there are.
pub const MAX_NOTICES_OF_A_KIND: usize = 50;

/// Room for any cue's entries in a snapshot beside the workspace: its state and broken reason,
/// preview, played, playlist mark and group warning, every problem it can have at once but for
/// their text and media reference (counted apart, [`cue_room`]), an Audio cue's media
/// lengths and format, and its shown length and Post-Wait.
pub const WEIGHT_PER_CUE: usize = 640;

/// More room for a Video cue: its media lengths with all of its movie's sound tracks
/// ([`crate::protocol::MAX_AUDIO_TRACKS`]), its picture's probe report and its missing-track
/// notice.
const WEIGHT_PER_VIDEO: usize = 2048;

/// Room for an output patch's notices (its device missing, unusable or short of channels, its
/// routing past the device, no mixer patch left for it), each with a message and a device name
/// at most [`MAX_NOTICE_TEXT`].
pub const WEIGHT_PER_PATCH: usize = 3 * (2 * MAX_NOTICE_TEXT + 256);

/// What a workspace in Show Mode has that one out of it has not.
const SHOW_MODE_KEY: &str = r#","show_mode":true"#;

/// Room for a cue list's playhead entry in a snapshot.
pub const WEIGHT_PER_LIST: usize = 128;

/// Added to the bound for each item an edit touches: the commas, brackets and keys around it
/// (a first stage brings its `stages` key).
const SLACK: usize = 64;

/// The length of `value` as JSON, pretty (a show file holds a workspace one level in, so two
/// more bytes a line) or compact (a message), or `None` past `limit`. Stops counting at the
/// limit, so a value far over it costs no more than one at it.
pub(crate) fn json_len(value: &impl Serialize, pretty: bool, limit: usize) -> Option<usize> {
    struct Count {
        bytes: usize,
        limit: usize,
        indent: usize,
    }
    impl io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let lines = buf.iter().filter(|b| **b == b'\n').count();
            self.bytes = self
                .bytes
                .saturating_add(buf.len())
                .saturating_add(lines.saturating_mul(self.indent));
            if self.bytes > self.limit {
                return Err(io::Error::other("over the limit"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count {
        bytes: 0,
        limit,
        indent: if pretty { 2 } else { 0 },
    };
    let written = if pretty {
        serde_json::to_writer_pretty(&mut count, value)
    } else {
        serde_json::to_writer(&mut count, value)
    };
    written.ok().map(|()| count.bytes)
}

fn compact(value: &impl Serialize) -> usize {
    json_len(value, false, usize::MAX).unwrap_or(usize::MAX)
}

/// What the snapshot adds for `cue` beside its JSON: [`WEIGHT_PER_CUE`], the more its kind
/// needs, [`MAX_PROBLEM_TEXT`] for each reason or name its problems can carry at once, and the
/// copy of its media reference its media problem carries. A disarmed cue's JSON is one byte
/// longer (`false`), so an armed cue has that byte here: arming and disarming, which a show
/// does without an edit, leave the weight as it is.
fn cue_room(cue: &Cue) -> usize {
    use CueKind as K;
    let (more, texts) = match &cue.kind {
        // A file's reason (unplayable, or its slices) and its patch's device.
        K::Audio { .. } => (0, 2),
        // Its input patch's device and reason, and its output patch's device.
        K::Mic { .. } => (0, 3),
        K::Video { .. } => (WEIGHT_PER_VIDEO, 2),
        // Its destination's host and its message.
        K::Network { .. } => (0, 2),
        // A patch's device (a Fade aimed at a patch, a Timecode cue's patch), a MIDI device, a
        // font.
        K::Fade { .. } | K::Timecode { .. } | K::Midi { .. } | K::Text { .. } => (0, 1),
        K::Group { .. }
        | K::Start { .. }
        | K::Stop { .. }
        | K::Pause { .. }
        | K::Load { .. }
        | K::Reset { .. }
        | K::Devamp { .. }
        | K::GoTo { .. }
        | K::Arm { .. }
        | K::Disarm { .. }
        | K::Target { .. }
        | K::Wait { .. }
        | K::Memo => (0, 0),
    };
    let media = cue.kind.media().map_or(0, compact);
    WEIGHT_PER_CUE
        .saturating_add(more)
        .saturating_add(texts * MAX_PROBLEM_TEXT)
        .saturating_add(media)
        .saturating_add(usize::from(cue.armed))
}

/// What the snapshot adds for `cues` and their descendants beside their JSON.
fn runtime_weight<'a>(cues: impl IntoIterator<Item = &'a Cue>) -> usize {
    cues.into_iter()
        .fold(0, |sum: usize, cue| sum.saturating_add(cue_room(cue)))
}

/// A cue with its descendants.
fn cue_weight(cue: &Cue) -> usize {
    compact(cue).saturating_add(runtime_weight(descendants(std::slice::from_ref(cue))))
}

/// A cue list without its cues (they are weighed as cues).
fn list_head_weight(list: &CueList) -> usize {
    // The list as it is written, cues left out: a key left out at its default weighs nothing
    // until it is set.
    let head = CueList {
        id: list.id,
        name: list.name.clone(),
        number: list.number.clone(),
        cues: Vec::new(),
        timecode: list.timecode.clone(),
        cart: list.cart,
        settings: list.settings.clone(),
    };
    compact(&head).saturating_add(WEIGHT_PER_LIST)
}

/// The weight of `ws`, or `None` past `limit` (counting stops there).
pub fn workspace_weight(ws: &Workspace, limit: usize) -> Option<usize> {
    let mut weight = json_len(ws, false, limit)?;
    // Show Mode is the engine's, not an edit, and a save and a snapshot write it in: a
    // workspace out of it has room for its key, so it weighs the same in it.
    if !ws.show_mode {
        weight = weight.saturating_add(SHOW_MODE_KEY.len());
    }
    weight = weight.saturating_add(ws.patches.len().saturating_mul(WEIGHT_PER_PATCH));
    for list in &ws.cue_lists {
        weight = weight.saturating_add(WEIGHT_PER_LIST);
        weight = weight.saturating_add(runtime_weight(descendants(&list.cues)));
        if weight > limit {
            return None;
        }
    }
    Some(weight)
}

/// An upper bound on one document's workspace weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Weight {
    bound: usize,
}

/// The weights of what an edit touches, read before it ([`Weight::before`]).
#[derive(Clone, Debug, Default)]
pub struct Touch {
    cues: Vec<(CueId, usize)>,
    /// The touched cue lists without their cues.
    heads: usize,
    /// The touched patches, stages and routes.
    items: usize,
    settings: usize,
}

impl Weight {
    /// The weight of `ws` as it is (a workspace being installed). One over the limit is still
    /// measured, so every edit that adds to it is refused.
    pub fn of(ws: &Workspace) -> Self {
        Self {
            bound: workspace_weight(ws, usize::MAX).unwrap_or(usize::MAX),
        }
    }

    pub fn bound(&self) -> usize {
        self.bound
    }

    /// Reads what an edit with `footprint` touches in `ws`, before it is applied.
    pub fn before(ws: &Workspace, footprint: &Footprint) -> Touch {
        touch(ws, footprint)
    }

    /// After an edit with `footprint` (read with [`Self::before`] as `before`): raises the
    /// bound by what each touched item grew, and when that passes the limit counts the whole
    /// workspace. `Err` if the workspace is over the limit: the caller undoes the edit, and
    /// the bound is as it was.
    pub fn after(
        &mut self,
        ws: &Workspace,
        footprint: &Footprint,
        before: &Touch,
    ) -> Result<(), CommandError> {
        let after = touch(ws, footprint);
        // Cues nest (a group and its child can both be touched), so each counts only what it
        // grew; lists' heads, the other items and the settings are apart, so their sums move
        // by exactly what changed.
        let growth = grown(&before.cues, &after.cues)
            .saturating_add(after.heads.saturating_sub(before.heads))
            .saturating_add(after.items.saturating_sub(before.items))
            .saturating_add(after.settings.saturating_sub(before.settings));
        let raised = self
            .bound
            .saturating_add(growth)
            .saturating_add(SLACK.saturating_mul(touched(footprint)));
        // An edit that added nothing (a delete, a move, a shorter value) is never refused, so a
        // workspace over the limit can still be made smaller.
        if raised <= MAX_WORKSPACE_WEIGHT || growth == 0 {
            self.bound = raised;
            return Ok(());
        }
        match workspace_weight(ws, MAX_WORKSPACE_WEIGHT) {
            Some(exact) => {
                self.bound = exact;
                Ok(())
            }
            None => Err(CommandError::WorkspaceTooLarge {
                limit: MAX_WORKSPACE_WEIGHT,
            }),
        }
    }

    /// The workspace was changed some other way: counted again.
    pub fn measure(&mut self, ws: &Workspace) {
        *self = Self::of(ws);
    }
}

/// Applies `command` to `ws` outside any history (a change the engine makes, such as media
/// references re-spelled for a new folder), refused as [`crate::History::execute_within`]
/// refuses an edit that would take the workspace past [`MAX_WORKSPACE_WEIGHT`]: then the
/// workspace is as it was and `weight` unchanged.
pub fn apply_within(
    ws: &mut Workspace,
    command: Command,
    weight: &mut Weight,
) -> Result<Inverse, CommandError> {
    let footprint = command.footprint();
    let before = Weight::before(ws, &footprint);
    let inverse = ws.apply(command)?;
    match weight.after(ws, &footprint, &before) {
        Ok(()) => Ok(inverse),
        Err(refused) => Err(match ws.apply_restoring(inverse) {
            Ok(_) => refused,
            Err(rollback) => CommandError::RollbackFailed {
                index: 0,
                source: Box::new(refused),
                rollback: Box::new(rollback),
            },
        }),
    }
}

/// What the cues in `new` grew by from `old` (a cue absent from `old` is new).
fn grown(old: &[(CueId, usize)], new: &[(CueId, usize)]) -> usize {
    let was: std::collections::HashMap<CueId, usize> = old.iter().copied().collect();
    new.iter().fold(0usize, |sum, (id, w)| {
        sum.saturating_add(w.saturating_sub(was.get(id).copied().unwrap_or(0)))
    })
}

/// How many items `footprint` names, each given [`SLACK`] for what surrounds it.
fn touched(fp: &Footprint) -> usize {
    fn n<T: Ord>(t: &Touched<T>) -> usize {
        t.changed.len().saturating_add(usize::from(t.reordered))
    }
    [
        fp.added.len(),
        fp.edited.len(),
        fp.moved.len(),
        n(&fp.lists),
        n(&fp.patches),
        n(&fp.network_patches),
        n(&fp.midi_patches),
        n(&fp.stages),
        n(&fp.routes),
        usize::from(fp.settings),
    ]
    .iter()
    .fold(0usize, |sum, k| sum.saturating_add(*k))
}

fn touch(ws: &Workspace, fp: &Footprint) -> Touch {
    let wanted: BTreeSet<CueId> = fp.added.union(&fp.edited).copied().collect();
    let cues = if wanted.is_empty() {
        Vec::new()
    } else {
        ws.cues()
            .filter(|c| wanted.contains(&c.id))
            .map(|c| (c.id, cue_weight(c)))
            .collect()
    };
    let heads = ws
        .cue_lists
        .iter()
        .filter(|l| fp.lists.changed.contains(&l.id))
        .fold(0usize, |sum, l| sum.saturating_add(list_head_weight(l)));
    let patches = ws
        .patches
        .iter()
        .filter(|p| fp.patches.changed.contains(&p.id))
        .count();
    let items = items_of(&ws.patches, &fp.patches, |p| p.id)
        .saturating_add(patches.saturating_mul(WEIGHT_PER_PATCH))
        .saturating_add(items_of(&ws.network_patches, &fp.network_patches, |p| p.id))
        .saturating_add(items_of(&ws.midi_patches, &fp.midi_patches, |p| p.id))
        .saturating_add(items_of(&ws.input_patches, &fp.input_patches, |p| p.id))
        .saturating_add(items_of(&ws.stages, &fp.stages, |s| s.id))
        .saturating_add(items_of(&ws.routes, &fp.routes, |r| r.id));
    let settings = if fp.settings {
        compact(&ws.settings).saturating_add(compact(&ws.name))
    } else {
        0
    };
    Touch {
        cues,
        heads,
        items,
        settings,
    }
}

fn items_of<T: Serialize, I: Ord>(all: &[T], touched: &Touched<I>, id: impl Fn(&T) -> I) -> usize {
    all.iter()
        .filter(|item| touched.changed.contains(&id(item)))
        .fold(0usize, |sum, item| sum.saturating_add(compact(item)))
}
