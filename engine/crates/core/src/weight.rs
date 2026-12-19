// SPDX-License-Identifier: GPL-3.0-or-later

//! How much of a server frame a workspace's snapshot takes: its weight. A workspace whose
//! snapshot is longer than [`MAX_SERVER_FRAME_BYTES`] cannot be sent, so no app could connect
//! to it. Every state the engine accepts stays within [`MAX_WORKSPACE_WEIGHT`]: a show file
//! over it is refused on load, and an edit, paste, undo or redo that would take the workspace
//! over it is refused and changes nothing ([`crate::History::execute_within`]).
//!
//! The weight is the workspace as compact JSON, plus room for what a snapshot says about each
//! cue and list beside it ([`WEIGHT_PER_CUE`], [`WEIGHT_PER_LIST`]). A problem naming a cue's
//! media carries a copy of its reference, so each reference is counted twice. A [`Weight`]
//! keeps an upper bound per document, raised by what each edit adds, so an edit costs what it
//! touches; the whole workspace is counted again only when the bound passes the limit.

use std::collections::BTreeSet;
use std::io;

use serde::Serialize;

use crate::changes::{Footprint, Touched};
use crate::command::CommandError;
use crate::cue::Cue;
use crate::model::{CueId, CueList, Workspace};
use crate::protocol::MAX_SERVER_FRAME_BYTES;
use crate::tree::descendants;

/// Room a snapshot gives what does not grow with the cues: the document state, the warnings,
/// problem reasons and the envelope.
const SNAPSHOT_RESERVE: usize = 2 * 1024 * 1024;

/// The most a workspace may weigh: the snapshot carrying it fits in one server frame.
pub const MAX_WORKSPACE_WEIGHT: usize = MAX_SERVER_FRAME_BYTES - SNAPSHOT_RESERVE;

/// Room for one cue's entries in a snapshot beside the workspace: its state and broken reason,
/// its problems (but their copy of its media reference, counted apart, and their reasons),
/// preview, played, playlist mark, group warning and media length, all at once.
pub const WEIGHT_PER_CUE: usize = 512;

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

/// What the snapshot adds for `cues` and their descendants beside their JSON.
fn runtime_weight<'a>(cues: impl IntoIterator<Item = &'a Cue>) -> usize {
    cues.into_iter().fold(0, |sum: usize, cue| {
        let media = cue.kind.media().map_or(0, compact);
        sum.saturating_add(WEIGHT_PER_CUE).saturating_add(media)
    })
}

/// A cue with its descendants.
fn cue_weight(cue: &Cue) -> usize {
    compact(cue).saturating_add(runtime_weight(descendants(std::slice::from_ref(cue))))
}

/// A cue list without its cues (they are weighed as cues).
fn list_head_weight(list: &CueList) -> usize {
    compact(&(&list.id, &list.name, &list.number)).saturating_add(WEIGHT_PER_LIST)
}

/// The weight of `ws`, or `None` past `limit` (counting stops there).
pub fn workspace_weight(ws: &Workspace, limit: usize) -> Option<usize> {
    let mut weight = json_len(ws, false, limit)?;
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

    /// A change of `n` cues' armed flags (not an undo step): `false` is one byte longer.
    pub fn armed(&mut self, n: usize) {
        self.bound = self.bound.saturating_add(n);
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
    let items = items_of(&ws.patches, &fp.patches, |p| p.id)
        .saturating_add(items_of(&ws.network_patches, &fp.network_patches, |p| p.id))
        .saturating_add(items_of(&ws.midi_patches, &fp.midi_patches, |p| p.id))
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
