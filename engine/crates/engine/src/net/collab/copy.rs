// SPDX-License-Identifier: GPL-3.0-or-later

//! This computer's copy of another computer's show, from which its own windows are served: they
//! get a snapshot at once, also while the link is down, and the show computer is asked for one
//! only when the copy cannot be right. Everything in it came over the network, so whatever no
//! engine would send is refused before a window sees it.
//!
//! It numbers revisions and seqs itself, on and on: the show computer's begin anew when its
//! engine does, and a window would take the show after that for an old one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use openlab_core::protocol::{
    CueMediaDuration, CueProblems, CueShownTimes, CueStateEntry, Delete, DocumentState,
    MAX_SERVER_FRAME_BYTES, PlayheadEntry, PlaylistNextEntry, RuntimeChange, ServerMessage,
    Snapshot, TimecodeInputState, TimecodeInputStatus, Upsert, WireCueState, WireProblem,
    WireWarning, encode_server,
};
use openlab_core::{
    CueContainer, CueId, CueIndex, CueKind, CueListId, Severity, Workspace, cue_is_sound, is_sound,
    repair,
};

/// Between two measurements of the copy it may grow by this much at least.
const GROWTH: usize = 1024 * 1024;
/// Cues looked at to carry out one change: one that takes more is had with a new snapshot.
const MAX_WORK: usize = 100_000_000;

/// The show computer sent what no engine sends, or more than fits one frame.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the show it sent cannot be used")]
pub(super) struct Unusable;

/// How a change met the copy.
#[derive(Debug, PartialEq)]
pub(super) enum Applied {
    /// It holds that already.
    Stale,
    /// What this computer's windows are told, in the copy's numbering.
    News(ServerMessage),
    /// The copy cannot be right without a new snapshot.
    Gap,
}

pub(super) struct Copy {
    /// The copy's own numbering, and the show computer's at the same point.
    revision: u64,
    seq: u64,
    host_revision: u64,
    host_seq: u64,
    pub(super) document: DocumentState,
    workspace: Workspace,
    index: CueIndex,
    states: BTreeMap<CueId, CueStateEntry>,
    problems: BTreeMap<CueId, Vec<WireProblem>>,
    group_warnings: BTreeSet<CueId>,
    /// With the number of the change that put each there.
    playheads: BTreeMap<CueListId, (Option<CueId>, u64)>,
    active_list: Option<CueListId>,
    previewing: BTreeSet<CueId>,
    previews_fading: BTreeSet<CueId>,
    auditioning: BTreeSet<CueId>,
    played: BTreeSet<CueId>,
    playlist_next: BTreeMap<CueId, CueId>,
    pub(super) warnings: Vec<WireWarning>,
    durations: BTreeMap<CueId, Arc<CueMediaDuration>>,
    shown: BTreeMap<CueId, CueShownTimes>,
    /// What the lists that follow timecode read: no snapshot says it.
    timecode: BTreeMap<CueListId, TimecodeInputStatus>,
    /// Its length on the wire when last measured, and what was added since at most.
    measured: usize,
    grown: usize,
}

impl Copy {
    /// The copy as `snapshot` has it. `before`: the copy it takes the place of.
    pub(super) fn new(snapshot: Snapshot, before: Option<&Self>) -> Result<Self, Unusable> {
        let Snapshot {
            revision: host_revision,
            runtime_seq: host_seq,
            document,
            mut workspace,
            cue_states,
            problems,
            group_warnings,
            playheads,
            active_list,
            previewing,
            previews_fading,
            auditioning,
            played,
            playlist_next,
            warnings,
            media_durations,
            shown_times,
        } = snapshot;
        // A window relies on what every engine keeps: ids that are one cue's, values in range.
        if (repair(&mut workspace).iter()).any(|issue| issue.severity == Severity::Error)
            || before.is_some_and(|b| b.workspace.id != workspace.id)
        {
            return Err(Unusable);
        }
        let after = |last: Option<u64>| last.unwrap_or(0).saturating_add(1);
        let mut copy = Self {
            revision: after(before.map(|b| b.revision)),
            seq: after(before.map(|b| b.seq)),
            host_revision,
            host_seq,
            document,
            index: CueIndex::build(&workspace),
            workspace,
            states: cue_states.into_iter().map(|s| (s.cue, s)).collect(),
            problems: (problems.into_iter())
                .map(|p| (p.cue, p.problems))
                .collect(),
            group_warnings: group_warnings.into_iter().collect(),
            playheads: (playheads.into_iter())
                .map(|p| (p.list, (p.cue, p.rev)))
                .collect(),
            active_list,
            previewing: previewing.into_iter().collect(),
            previews_fading: previews_fading.into_iter().collect(),
            auditioning: auditioning.into_iter().collect(),
            played: played.into_iter().collect(),
            playlist_next: playlist_next
                .into_iter()
                .map(|p| (p.group, p.cue))
                .collect(),
            warnings,
            durations: media_durations.into_iter().map(|d| (d.cue, d)).collect(),
            shown: shown_times.into_iter().map(|t| (t.cue, t)).collect(),
            // The show computer says again what each list reads, after its snapshot.
            timecode: BTreeMap::new(),
            measured: 0,
            grown: 0,
        };
        copy.measure()?;
        Ok(copy)
    }

    pub(super) fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub(super) fn index(&self) -> &CueIndex {
        &self.index
    }

    /// The whole of it, as a window is sent it.
    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            revision: self.revision,
            runtime_seq: self.seq,
            document: self.document.clone(),
            workspace: self.workspace.clone(),
            cue_states: self.states.values().cloned().collect(),
            problems: (self.problems.iter())
                .map(|(cue, problems)| CueProblems {
                    cue: *cue,
                    problems: problems.clone(),
                })
                .collect(),
            group_warnings: self.group_warnings.iter().copied().collect(),
            playheads: (self.playheads.iter())
                .map(|(list, (cue, rev))| PlayheadEntry {
                    list: *list,
                    cue: *cue,
                    rev: *rev,
                })
                .collect(),
            // One that is gone: GO is on the first there is, as the absence says.
            active_list: (self.active_list)
                .filter(|list| self.workspace.cue_lists.iter().any(|l| l.id == *list)),
            previewing: self.previewing.iter().copied().collect(),
            previews_fading: self.previews_fading.iter().copied().collect(),
            auditioning: self.auditioning.iter().copied().collect(),
            played: self.played.iter().copied().collect(),
            playlist_next: (self.playlist_next.iter())
                .map(|(group, cue)| PlaylistNextEntry {
                    group: *group,
                    cue: *cue,
                })
                .collect(),
            warnings: self.warnings.clone(),
            media_durations: self.durations.values().cloned().collect(),
            shown_times: self.shown.values().cloned().collect(),
        }
    }

    /// After a snapshot, what lists that follow timecode read; `None`: none does.
    pub(super) fn timecode_again(&mut self) -> Option<ServerMessage> {
        if self.timecode.is_empty() {
            return None;
        }
        self.seq = self.seq.saturating_add(1);
        let changes = self.timecode.values().cloned();
        Some(ServerMessage::Runtime {
            seq: self.seq,
            changes: changes.map(RuntimeChange::TimecodeInput).collect(),
        })
    }

    /// The copy's number for the show computer's `revision`, which an answer names.
    pub(super) fn revision_of(&self, revision: u64) -> u64 {
        let ahead = revision.saturating_sub(self.host_revision);
        self.revision.saturating_add(ahead)
    }

    /// As [`Self::revision_of`], for a `runtime` seq.
    pub(super) fn seq_of(&self, seq: u64) -> u64 {
        self.seq.saturating_add(seq.saturating_sub(self.host_seq))
    }

    /// `length`: the message's, on the wire.
    pub(super) fn model_changed(
        &mut self,
        revision: u64,
        upserts: Vec<Upsert>,
        deletes: Vec<Delete>,
        length: usize,
    ) -> Result<Applied, Unusable> {
        if revision <= self.host_revision {
            return Ok(Applied::Stale);
        }
        let changes = upserts.len().saturating_add(deletes.len());
        if revision - self.host_revision != 1
            || changes.saturating_mul(self.index.len()) > MAX_WORK
            || !self.apply(&upserts, &deletes)
        {
            return Ok(Applied::Gap);
        }
        self.host_revision = revision;
        self.revision = self.revision.saturating_add(1);
        self.grew(length)?;
        Ok(Applied::News(ServerMessage::ModelChanged {
            revision: self.revision,
            upserts,
            deletes,
        }))
    }

    /// Whether the change was carried out; if not, nothing changed.
    fn apply(&mut self, upserts: &[Upsert], deletes: &[Delete]) -> bool {
        let depths: Option<Vec<_>> = upserts.iter().map(|u| self.in_place(u)).collect();
        if let Some(depths) = depths.filter(|_| deletes.is_empty()) {
            // New values for cues that stay where they are: the most of a show's edits.
            return (depths.iter()).all(|(cue, depth)| cue_is_sound(&self.workspace, cue, *depth))
                && self.workspace.apply_changes(upserts, deletes).is_ok();
        }
        let mut changed = self.workspace.clone();
        if changed.apply_changes(upserts, deletes).is_err() || !is_sound(&changed) {
            return false;
        }
        self.index = CueIndex::build(&changed);
        self.workspace = changed;
        true
    }

    /// The cue of an upsert that only gives new values to what stands there already, and its
    /// depth. A group brings its children, so it never does.
    fn in_place<'a>(&self, upsert: &'a Upsert) -> Option<(&'a openlab_core::Cue, usize)> {
        let Upsert::Cue {
            list,
            parent,
            index,
            cue,
        } = upsert
        else {
            return None;
        };
        let container = parent.map_or(CueContainer::List(*list), CueContainer::Group);
        let group = |cue: &openlab_core::Cue| matches!(cue.kind, CueKind::Group { .. });
        let stays = !group(cue)
            && self.index.container(cue.id) == Some(container)
            && self.index.position(cue.id) == usize::try_from(*index).ok()
            && (self.index.locate(&self.workspace, cue.id)).is_some_and(|held| !group(held));
        stays.then(|| (&**cue, self.index.ancestors(cue.id).count() + 1))
    }

    pub(super) fn runtime(
        &mut self,
        seq: u64,
        changes: Vec<RuntimeChange>,
        length: usize,
    ) -> Result<Applied, Unusable> {
        if seq <= self.host_seq {
            return Ok(Applied::Stale);
        }
        if seq - self.host_seq != 1 {
            return Ok(Applied::Gap);
        }
        self.host_seq = seq;
        self.seq = self.seq.saturating_add(1);
        for change in &changes {
            self.change(change);
        }
        self.grew(length)?;
        Ok(Applied::News(ServerMessage::Runtime {
            seq: self.seq,
            changes,
        }))
    }

    fn change(&mut self, change: &RuntimeChange) {
        match change {
            RuntimeChange::CueState {
                cue,
                state,
                reason,
                tailing,
                crossfade,
            } => {
                if *state == WireCueState::Idle && !tailing {
                    self.states.remove(cue);
                } else {
                    let entry = CueStateEntry {
                        cue: *cue,
                        state: *state,
                        reason: *reason,
                        tailing: *tailing,
                        crossfade: *crossfade,
                    };
                    self.states.insert(*cue, entry);
                }
            }
            RuntimeChange::Problems { cue, problems } if problems.is_empty() => {
                self.problems.remove(cue);
            }
            RuntimeChange::Problems { cue, problems } => {
                self.problems.insert(*cue, problems.clone());
            }
            RuntimeChange::GroupWarning { group, warning } => {
                set(&mut self.group_warnings, *group, *warning);
            }
            RuntimeChange::Playhead {
                list,
                cue,
                rev,
                active,
                ..
            } => {
                self.playheads.insert(*list, (*cue, *rev));
                if *active {
                    self.active_list = Some(*list);
                }
            }
            RuntimeChange::Preview {
                cue,
                active,
                fading,
            } => {
                set(&mut self.previewing, *cue, *active);
                set(&mut self.previews_fading, *cue, *active && *fading);
            }
            RuntimeChange::Auditioning { cue, active } => {
                set(&mut self.auditioning, *cue, *active);
            }
            RuntimeChange::Played { cue, played } => set(&mut self.played, *cue, *played),
            RuntimeChange::PlaylistNext {
                group,
                cue: Some(cue),
            } => {
                self.playlist_next.insert(*group, *cue);
            }
            RuntimeChange::PlaylistNext { group, cue: None } => {
                self.playlist_next.remove(group);
            }
            RuntimeChange::MediaDuration(media) => {
                // All absent: not known now.
                if media.file.is_none() && media.duration.is_none() && media.picture.is_none() {
                    self.durations.remove(&media.cue);
                } else {
                    self.durations.insert(media.cue, Arc::new(media.clone()));
                }
            }
            RuntimeChange::ShownTimes(times) => {
                // Both absent: it has nothing to show.
                if times.length.is_none() && times.post_wait.is_none() {
                    self.shown.remove(&times.cue);
                } else {
                    self.shown.insert(times.cue, times.clone());
                }
            }
            RuntimeChange::TimecodeInput(status) => {
                if status.state == TimecodeInputState::Off {
                    self.timecode.remove(&status.list);
                } else {
                    self.timecode.insert(status.list, status.clone());
                }
            }
            // Of the moment: no snapshot holds them.
            RuntimeChange::GoProtection { .. } | RuntimeChange::Warning { .. } => {}
        }
    }

    /// Something of `length` was put in: a show computer that never stops adding ends here.
    pub(super) fn grew(&mut self, length: usize) -> Result<(), Unusable> {
        self.grown = self.grown.saturating_add(length);
        if self.grown > GROWTH.max(MAX_SERVER_FRAME_BYTES.saturating_sub(self.measured)) {
            self.measure()?;
        }
        Ok(())
    }

    /// Every engine keeps its shows within what one snapshot can carry, and so must this one.
    fn measure(&mut self) -> Result<(), Unusable> {
        let snapshot = Box::new(self.snapshot());
        let text = encode_server(&ServerMessage::Snapshot { snapshot }).map_err(|_| Unusable)?;
        (self.measured, self.grown) = (text.len(), 0);
        Ok(())
    }
}

fn set(cues: &mut BTreeSet<CueId>, cue: CueId, on: bool) {
    if on {
        cues.insert(cue);
    } else {
        cues.remove(&cue);
    }
}

#[cfg(test)]
mod tests;
