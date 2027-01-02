// SPDX-License-Identifier: GPL-3.0-or-later

//! The OSC side's copy of the workspace. It is built from a `snapshot`
//! and kept current from the `model_changed`, `runtime` and `document` broadcasts with the
//! reference client logic (`Workspace::apply_changes`), so answering an OSC message never asks
//! the control thread anything. A gap in the numbering, or an edit that does not apply, means
//! the copy cannot be trusted: the caller asks for a new snapshot.
//!
//! Besides the model it holds what the OSC queries need that the model does not say: each cue's
//! run state, the playheads, and which cue list is the active one.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openlab_core::protocol::{
    Delete, DocId, DocumentState, ProgressItem, RuntimeChange, ServerMessage, Snapshot, StageEntry,
    Upsert, WaitProgress, WireCueState, WireWait,
};
use openlab_core::{
    Cue, CueId, CueKind, CueList, CueListId, CueProperty, MidiMessageType, OscAccess, OscRights,
    StageId, Workspace, WorkspaceId,
};
use serde_json::{Map, Value, json};

use crate::osc::events::{CueEvent, Facts, Happened};
use crate::osc::writes::{self, is_running};
use crate::osc::{CueField, Form, OscShow, OverrideSwitch, Setting, Target, upper};

/// Most cues one change reports on one by one. Past it one `__root__` update ("ask again") is
/// sent instead, so pasting 500 cues does not become 2000 datagrams for every subscriber.
pub const MAX_CUE_UPDATES: usize = 32;

/// Deepest group nesting `/cueLists` and the cue objects write out; a group below it is written
/// with no children. Keeps a hostile show from overflowing the stack.
const MAX_OBJECT_DEPTH: usize = 16;

/// What an update message is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateId {
    Cue(CueId),
    List(CueListId),
    /// QLab's `__root__`: the top level, the list of cue lists.
    Root,
}

/// The passcode table peers are judged by.
pub(crate) fn access_in_force(settings: &openlab_core::WorkspaceSettings) -> &OscAccess {
    // OSC access off (Workspace Settings, OSC): every peer is judged by a table that grants
    // nothing, so every message is `denied`, and sessions made under the real table end when
    // the copy sees the table change.
    static NO_ACCESS: OscAccess = OscAccess {
        no_passcode: OscRights::NONE,
        passcodes: Vec::new(),
    };
    if settings.osc_enabled {
        &settings.osc_access
    } else {
        &NO_ACCESS
    }
}

/// What changed, for the update messages (NET-05): QLab 5's three kinds, as captured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Update {
    /// `/update/workspace/{ws}/cue_id/{id}`: this cue (or cue list, or the root) changed; ask.
    Id(UpdateId),
    /// `.../cueList/{list}/playbackPosition`: the playhead moved (`None`: past the end).
    Playhead { list: CueListId, cue: Option<CueId> },
    /// `.../dashboard`: the playhead moved, a cue started, or the cue tree changed shape.
    Dashboard,
    /// `.../liveFadePreview`: the workspace's live fade preview was switched; ask.
    LiveFadePreview,
    /// `.../alwaysAudition`: the workspace's always audition was switched; ask.
    AlwaysAudition,
    /// `.../auditionMonitors`: the last of the audition windows opened, or one of all closed; ask.
    AuditionMonitors,
}

/// How a broadcast met the copy.
#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    /// Already contained (at or below the copy's revision or seq): ignored.
    Stale,
    /// Applied.
    Updates(Vec<Update>),
    /// A message was missed, or an edit did not apply: a new snapshot is needed.
    Resync,
}

/// How far the cues of each doc are, as the last `progress` said: kept beside the copies, as only the
/// latest is of use.
#[derive(Debug, Default)]
pub struct LatestProgress(Mutex<HashMap<DocId, DocProgress>>);

type DocProgress = (Vec<ProgressItem>, Vec<WaitProgress>);

impl LatestProgress {
    /// Takes in a broadcast of `doc`'s.
    pub fn note(&self, doc: DocId, message: &ServerMessage) {
        match message {
            ServerMessage::Progress { items, waits, .. } => {
                crate::lock(&self.0).insert(doc, (items.clone(), waits.clone()));
            }
            // Nothing says how far the last cue got once none runs, and a cue started again must not be
            // read as far as it was the time before.
            ServerMessage::Runtime { changes, .. } => {
                let mut docs = crate::lock(&self.0);
                let Some((items, waits)) = docs.get_mut(&doc) else {
                    return;
                };
                for change in changes {
                    if let RuntimeChange::CueState { cue, state, .. } = change
                        && *state == WireCueState::Idle
                    {
                        items.retain(|item| item.cue != *cue);
                        waits.retain(|wait| wait.cue != *cue);
                    }
                }
            }
            ServerMessage::Closed { .. } => {
                crate::lock(&self.0).remove(&doc);
            }
            _ => {}
        }
    }

    /// Seconds since `part` of `cue` began, and what is left of it where that is known.
    fn of(&self, doc: DocId, cue: CueId, part: Part) -> Option<(f64, Option<f64>)> {
        let docs = crate::lock(&self.0);
        let (items, waits) = docs.get(&doc)?;
        match part {
            Part::Action => (items.iter())
                .find(|item| item.cue == cue)
                .map(|item| (item.elapsed, item.remaining)),
            Part::Wait(wait) => (waits.iter())
                .find(|w| w.cue == cue && w.wait == wait)
                .map(|w| (w.elapsed, Some(w.remaining))),
        }
    }
}

/// A part of a cue that takes time.
#[derive(Clone, Copy)]
enum Part {
    Action,
    Wait(WireWait),
}

/// What a copy reads where the engine keeps it, as no numbered broadcast says it.
#[derive(Debug)]
pub struct Followed {
    pub doc: DocId,
    pub progress: Arc<LatestProgress>,
    /// The Override Controls switches that are off, a bit each.
    pub overrides_off: Arc<AtomicU16>,
    pub go_windows: Arc<GoWindows>,
    pub playlist_currents: Arc<PlaylistCurrents>,
}

/// The cue each playlist group of each doc is on, as the control loop says.
#[derive(Debug, Default)]
pub struct PlaylistCurrents(Mutex<HashMap<DocId, HashMap<CueId, CueId>>>);

impl PlaylistCurrents {
    /// All of `doc`'s, `current` being (group, child); empty: none, or the doc closed.
    pub fn set(&self, doc: DocId, current: impl Iterator<Item = (CueId, CueId)>) {
        let current: HashMap<CueId, CueId> = current.collect();
        let mut docs = crate::lock(&self.0);
        match current.is_empty() {
            true => docs.remove(&doc),
            false => docs.insert(doc, current),
        };
    }

    fn get(&self, doc: DocId, group: CueId) -> Option<CueId> {
        crate::lock(&self.0).get(&doc)?.get(&group).copied()
    }
}

/// When double-GO protection of each doc ends, as the control loop says.
#[derive(Debug, Default)]
pub struct GoWindows(Mutex<HashMap<DocId, Instant>>);

impl GoWindows {
    /// `left`: how long it goes on; `None`: a GO is taken now, or the doc closed.
    pub fn set(&self, doc: DocId, left: Option<Duration>) {
        let ends = left.and_then(|left| Instant::now().checked_add(left));
        let mut docs = crate::lock(&self.0);
        match ends {
            Some(ends) => docs.insert(doc, ends),
            None => docs.remove(&doc),
        };
    }

    /// The seconds until a GO is taken again.
    fn left(&self, doc: DocId) -> f64 {
        let ends = crate::lock(&self.0).get(&doc).copied();
        ends.map_or(0.0, |ends| {
            ends.saturating_duration_since(Instant::now()).as_secs_f64()
        })
    }
}

#[derive(Debug)]
pub struct Mirror {
    workspace: Workspace,
    revision: u64,
    runtime_seq: u64,
    document: DocumentState,
    playheads: HashMap<CueListId, Option<CueId>>,
    /// Cues that are not idle.
    states: HashMap<CueId, WireCueState>,
    /// The list `/go` and `/playhead` act on: the one whose playhead moved last (QLab: the list
    /// on display, which selecting a cue in another list switches), as the engine last said.
    active: Option<CueListId>,
    /// Each Audio cue's action length in seconds where the engine knows it (its media
    /// durations): what `/cue/{n}/duration` answers for it. One entry per Audio cue at most.
    lengths: HashMap<CueId, f64>,
    /// What the cue list shows of each group (its length) and of each playlist child (the time
    /// to the next one), seconds, as the engine says it (`shown_times`); never worked out here.
    shown: HashMap<CueId, (Option<f64>, Option<f64>)>,
    /// The length of each cue's file, and how many channels it has, where the engine knows them.
    files: HashMap<CueId, (Option<f64>, Option<u16>)>,
    /// Cues running or previewing on the audition outputs.
    auditioning: HashSet<CueId>,
    /// The stages whose audition window is open, as the engine last said.
    windows: HashSet<StageId>,
    /// Whether the stage host has video output, where one has said.
    video: Option<bool>,
    /// Cues whose audio effects still sound after them.
    tailing: HashSet<CueId>,
    /// The cues falling in their playlist's crossfade.
    falling: HashSet<CueId>,
    /// The cue each playlist group plays next.
    playlist_next: HashMap<CueId, CueId>,
    live: Option<Followed>,
    /// Cues being previewed.
    previewing: HashSet<CueId>,
    /// What cues that were removed while active are called, until their stop has been
    /// told.
    removed: HashMap<CueId, Facts>,
}

/// Where a cue sits: its list, the groups around it (outermost first) and its place among its
/// siblings.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Location {
    list: CueListId,
    groups: Vec<CueId>,
    index: usize,
}

impl Mirror {
    pub fn from_snapshot(snapshot: Snapshot) -> Self {
        Self {
            falling: (snapshot.cue_states.iter())
                .filter(|entry| entry.crossfade.is_some())
                .map(|entry| entry.cue)
                .collect(),
            tailing: (snapshot.cue_states.iter())
                .filter(|entry| entry.tailing)
                .map(|entry| entry.cue)
                .collect(),
            playlist_next: (snapshot.playlist_next.iter())
                .map(|entry| (entry.group, entry.cue))
                .collect(),
            live: None,
            previewing: snapshot.previewing.iter().copied().collect(),
            removed: HashMap::new(),
            active: snapshot.active_list,
            playheads: snapshot.playheads.iter().map(|p| (p.list, p.cue)).collect(),
            states: snapshot
                .cue_states
                .iter()
                .map(|entry| (entry.cue, entry.state))
                .collect(),
            workspace: snapshot.workspace,
            revision: snapshot.revision,
            runtime_seq: snapshot.runtime_seq,
            document: snapshot.document,
            shown: (snapshot.shown_times.iter())
                .map(|times| (times.cue, (times.length, times.post_wait)))
                .collect(),
            lengths: snapshot
                .media_durations
                .iter()
                .filter_map(|m| Some((m.cue, m.duration?)))
                .collect(),
            files: snapshot
                .media_durations
                .iter()
                .map(|m| (m.cue, (m.file, m.channels)))
                .collect(),
            auditioning: snapshot.auditioning.into_iter().collect(),
            windows: HashSet::new(),
            video: None,
        }
    }

    /// The child the playlist `group` is on.
    fn playlist_current(&self, group: CueId) -> Option<CueId> {
        let live = self.live.as_ref()?;
        live.playlist_currents.get(live.doc, group)
    }

    /// The model revision the copy is at.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The last `runtime` seq folded in.
    pub fn runtime_seq(&self) -> u64 {
        self.runtime_seq
    }

    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace.id
    }

    /// The passcode table.
    pub fn access(&self) -> &OscAccess {
        access_in_force(&self.workspace.settings)
    }

    /// The address of its own the workspace gave `action`.
    pub fn custom_address(&self, action: openlab_core::OscControlAction) -> Option<String> {
        let controls = &self.workspace.settings.osc_controls;
        controls.get(action).map(str::to_owned)
    }

    /// Whether the workspace's show log records the OSC messages the engine receives.
    pub fn logs_osc_in(&self) -> bool {
        self.workspace.settings.log_osc_in
    }

    /// Takes over from the copy this one replaces, if it is the same workspace, what a snapshot
    /// does not say: the audition windows.
    pub fn inherit(&mut self, old: &Mirror) {
        if old.workspace.id != self.workspace.id {
            return;
        }
        self.windows.clone_from(&old.windows);
        self.removed.clone_from(&old.removed);
        self.video = old.video;
    }

    /// Reads how far the cues are, and the Override Controls, there.
    pub fn follow(&mut self, live: Followed) {
        self.live = Some(live);
    }

    /// Seconds since `part` of `cue` began and that as a share of its whole length, 0 to 1; both 0 while
    /// it does not run, and the share while no end is known.
    fn progress(&self, cue: CueId, part: Part) -> (f64, f64) {
        let known = (self.live.as_ref())
            .filter(|_| is_active(self.running_state(cue)))
            .and_then(|live| live.progress.of(live.doc, cue, part));
        let Some((elapsed, remaining)) = known else {
            return (0.0, 0.0);
        };
        let whole = remaining.map(|left| elapsed + left).filter(|w| *w > 0.0);
        let share = whole.map_or(0.0, |whole| (elapsed / whole).clamp(0.0, 1.0));
        (elapsed, share)
    }

    /// The length a group is shown to last (`None`: blank), and a playlist child's time to the
    /// next one.
    fn shown_times(&self, cue: CueId) -> (Option<f64>, Option<f64>) {
        self.shown.get(&cue).copied().unwrap_or_default()
    }

    /// As [`Self::progress`] for the action, which a group counts no further than its shown
    /// length (a blank one has none to stop at).
    fn action_progress(&self, cue: &Cue) -> (f64, f64) {
        let (elapsed, share) = self.progress(cue.id, Part::Action);
        match self.shown_times(cue.id).0 {
            Some(length) if matches!(cue.kind, CueKind::Group { .. }) => {
                (elapsed.min(length), share)
            }
            _ => (elapsed, share),
        }
    }

    /// The post-wait's progress. A playlist's child counts to the next one instead of its own:
    /// nothing once that is reached or the next has started.
    fn post_wait_progress(&self, cue: CueId) -> (f64, f64) {
        let Some(to_next) = self.shown_times(cue).1 else {
            return self.progress(cue, POST_WAIT);
        };
        let elapsed = self.progress(cue, Part::Action).0;
        if elapsed >= to_next || self.falling.contains(&cue) {
            return (0.0, 0.0);
        }
        (elapsed, elapsed / to_next)
    }

    /// Whether an Override Controls switch holds back what the cue sends.
    fn is_overridden(&self, cue: &Cue) -> bool {
        let off = (self.live.as_ref()).map_or(0, |live| live.overrides_off.load(Ordering::SeqCst));
        let switch = match &cue.kind {
            CueKind::Network { destination, .. } => {
                let both = OverrideSwitch::NetworkExternalOutput.bit()
                    | OverrideSwitch::NetworkLocalOutput.bit();
                // With one kind off the engine says which destinations are of it.
                return off & both == both || self.document.network_held_back.contains(destination);
            }
            CueKind::Timecode { .. } => OverrideSwitch::TimecodeOutput,
            CueKind::Midi { message, .. } => match message.message_type {
                MidiMessageType::Voice => OverrideSwitch::MidiOutput,
                MidiMessageType::Msc => OverrideSwitch::MscOutput,
                MidiMessageType::Sysex => OverrideSwitch::SysexOutput,
            },
            _ => return false,
        };
        off & switch.bit() != 0
    }

    /// The whole path of a cue's file; empty for none. `None`: it has no place for one.
    fn file_target(&self, cue: &Cue) -> Option<String> {
        let (CueKind::Audio { media, .. } | CueKind::Video { media, .. }) = &cue.kind else {
            return None;
        };
        let Some(media) = media else {
            return Some(String::new());
        };
        let show = self.document.path.as_deref().unwrap_or("");
        let show = openlab_core::to_portable(show, openlab_core::PathStyle::host());
        let folder = show.rfind('/').and_then(|end| show.get(..=end));
        Some(openlab_core::resolve(media.as_str(), folder.unwrap_or("")))
    }

    /// What a replacement of this copy by `new` means for subscribers: the root changed if the
    /// workspace differs, and a playhead update for each list whose playhead moved.
    pub fn updates_to(&self, new: &Mirror) -> Vec<Update> {
        let mut updates = Vec::new();
        let mut dashboard = false;
        if self.workspace != new.workspace {
            updates.push(Update::Id(UpdateId::Root));
            dashboard = true;
        }
        for list in &new.workspace.cue_lists {
            let before = self.playheads.get(&list.id).copied().flatten();
            let after = new.playheads.get(&list.id).copied().flatten();
            if before != after {
                updates.push(Update::Playhead {
                    list: list.id,
                    cue: after,
                });
                dashboard = true;
            }
        }
        if dashboard || self.states != new.states || self.auditioning != new.auditioning {
            updates.push(Update::Dashboard);
        }
        updates
    }

    pub fn model_changed(
        &mut self,
        revision: u64,
        upserts: &[Upsert],
        deletes: &[Delete],
    ) -> Applied {
        if revision <= self.revision {
            return Applied::Stale;
        }
        if revision != self.revision + 1 {
            return Applied::Resync;
        }
        let mut touched: Vec<CueId> = Vec::new();
        let mut touch = |id| push_told(&mut touched, id);
        let mut root = false;
        for delete in deletes {
            match delete {
                Delete::Cue { id } => touch(*id),
                Delete::CueList { .. } => root = true,
                Delete::Patch { .. }
                | Delete::NetworkPatch { .. }
                | Delete::MidiPatch { .. }
                | Delete::InputPatch { .. }
                | Delete::Stage { .. }
                | Delete::Route { .. } => {}
            }
        }
        for upsert in upserts {
            match upsert {
                Upsert::Cue { cue, .. } => touch(cue.id),
                Upsert::CueList { .. } => root = true,
                Upsert::Patch { .. }
                | Upsert::NetworkPatch { .. }
                | Upsert::MidiPatch { .. }
                | Upsert::InputPatch { .. }
                | Upsert::Stage { .. }
                | Upsert::Route { .. }
                | Upsert::Settings { .. } => {}
            }
        }
        // Where each cue was, judged before the edit (a deleted cue is gone afterwards).
        let overflow = touched.len() > MAX_CUE_UPDATES;
        let before: Vec<Option<Location>> = if overflow {
            Vec::new()
        } else {
            touched
                .iter()
                .map(|id| locate(&self.workspace, *id))
                .collect()
        };
        self.keep_facts(deletes);
        if self.workspace.apply_changes(upserts, deletes).is_err() {
            return Applied::Resync;
        }
        self.revision = revision;
        self.forget_missing_lists();
        let mut updates = Updates {
            root,
            ..Updates::default()
        };
        if overflow {
            updates.root = true;
            updates.dashboard = true;
        } else {
            for (id, was) in touched.iter().zip(before) {
                let now = locate(&self.workspace, *id);
                // A cue that stayed where it was (or was never there) changed its properties
                // only; one that was added, removed or moved changed the shape of its list and of
                // the groups around it.
                updates.cue(*id);
                if was == now {
                    continue;
                }
                for place in [was, now].into_iter().flatten() {
                    updates.parents(&place);
                }
                updates.root = true;
                updates.dashboard = true;
            }
        }
        Applied::Updates(updates.finish())
    }

    pub fn runtime(&mut self, seq: u64, changes: &[RuntimeChange]) -> Applied {
        if seq <= self.runtime_seq {
            return Applied::Stale;
        }
        if seq != self.runtime_seq + 1 {
            return Applied::Resync;
        }
        self.runtime_seq = seq;
        // Those that stopped before this: the stops told last have been read by now.
        let (states, previewing) = (&self.states, &self.previewing);
        self.removed
            .retain(|cue, _| is_active(states.get(cue).copied()) || previewing.contains(cue));
        let mut updates = Updates::default();
        let mut playheads = Vec::new();
        let mut states: Vec<CueId> = Vec::new();
        let mut timed: Vec<CueId> = Vec::new();
        for change in changes {
            match change {
                RuntimeChange::CueState {
                    cue,
                    state,
                    tailing,
                    crossfade,
                    ..
                } => {
                    if crossfade.is_some() {
                        self.falling.insert(*cue);
                    } else {
                        self.falling.remove(cue);
                    }
                    if *tailing {
                        self.tailing.insert(*cue);
                    } else {
                        self.tailing.remove(cue);
                    }
                    let was = self.states.get(cue).copied();
                    if *state == WireCueState::Idle {
                        self.states.remove(cue);
                    } else {
                        self.states.insert(*cue, *state);
                    }
                    // A cue that went from idle to active is a start: the dashboard shows it.
                    if !is_active(was) && is_active(Some(*state)) {
                        updates.dashboard = true;
                    }
                    push_told(&mut states, *cue);
                }
                RuntimeChange::Auditioning { cue, active } => {
                    if *active {
                        self.auditioning.insert(*cue);
                    } else {
                        self.auditioning.remove(cue);
                    }
                    push_told(&mut states, *cue);
                }
                RuntimeChange::Preview { cue, active, .. } => {
                    if *active {
                        self.previewing.insert(*cue);
                    } else {
                        self.previewing.remove(cue);
                    }
                }
                RuntimeChange::PlaylistNext { group, cue } => {
                    let before = match cue {
                        Some(cue) => self.playlist_next.insert(*group, *cue),
                        None => self.playlist_next.remove(group),
                    };
                    for changed in [before, *cue].into_iter().flatten() {
                        push_told(&mut states, changed);
                    }
                }
                RuntimeChange::MediaDuration(media) => {
                    match (media.file, media.channels) {
                        (None, None) => self.files.remove(&media.cue),
                        known => self.files.insert(media.cue, known),
                    };
                    match media.duration {
                        Some(length) => self.lengths.insert(media.cue, length),
                        None => self.lengths.remove(&media.cue),
                    };
                }
                RuntimeChange::ShownTimes(times) => {
                    match (times.length, times.post_wait) {
                        (None, None) => self.shown.remove(&times.cue),
                        now => self.shown.insert(times.cue, now),
                    };
                    push_told(&mut timed, times.cue);
                }
                RuntimeChange::Playhead {
                    list, cue, active, ..
                } => {
                    if *active {
                        self.active = Some(*list);
                    }
                    // Only a move is news.
                    if self.playheads.insert(*list, *cue) == Some(*cue) {
                        continue;
                    }
                    playheads.push(Update::Playhead {
                        list: *list,
                        cue: *cue,
                    });
                    updates.dashboard = true;
                }
                _ => {}
            }
        }
        if states.len() > MAX_CUE_UPDATES || timed.len() > MAX_CUE_UPDATES {
            updates.root = true;
        } else {
            for cue in timed {
                updates.cue(cue);
            }
            for cue in states {
                updates.cue(cue);
                if let Some(place) = locate(&self.workspace, cue) {
                    updates.parents(&place);
                    updates.root = true;
                }
            }
        }
        Applied::Updates(updates.finish_with(playheads))
    }

    /// What the `runtime` broadcast `seq` with `changes`, not applied yet, is to those who listen, in
    /// order. `gone`: the cues that GOs just told of started, whose start is no event of its own. None
    /// of one the copy has already, or that comes after one it missed.
    pub fn events(
        &self,
        seq: u64,
        changes: &[RuntimeChange],
        mut gone: Vec<CueId>,
    ) -> Vec<Happened> {
        let mut events = Vec::new();
        if seq != self.runtime_seq + 1 {
            return events;
        }
        let mut states: HashMap<CueId, WireCueState> = HashMap::new();
        let mut previews: HashMap<CueId, bool> = HashMap::new();
        let mut playheads: HashMap<CueListId, Option<CueId>> = HashMap::new();
        let mut current = MirrorShow(self).active_list();
        for change in changes {
            match change {
                RuntimeChange::CueState { cue, state, .. } => {
                    let was = states.insert(*cue, *state).or(self.running_state(*cue));
                    let state = Some(*state);
                    let resumed =
                        was == Some(WireCueState::Paused) && state != Some(WireCueState::Stopping);
                    if is_running(state) && (!is_active(was) || resumed) {
                        match gone.iter().position(|went| went == cue) {
                            Some(at) => drop(gone.swap_remove(at)),
                            None => events.push(Happened::Cue(CueEvent::Start, Some(*cue))),
                        }
                    } else if is_active(was) && !is_active(state) {
                        events.push(Happened::Cue(CueEvent::Stop, Some(*cue)));
                    }
                }
                RuntimeChange::Preview { cue, active, .. } => {
                    let was = previews.insert(*cue, *active);
                    if was.unwrap_or_else(|| self.previewing.contains(cue)) != *active {
                        let event = match active {
                            true => CueEvent::Start,
                            false => CueEvent::Stop,
                        };
                        events.push(Happened::Cue(event, Some(*cue)));
                    }
                }
                RuntimeChange::Playhead {
                    list, cue, active, ..
                } => {
                    if *active {
                        current = Some(*list);
                    }
                    let was = (playheads.insert(*list, *cue))
                        .or_else(|| self.playheads.get(list).copied());
                    if was != Some(*cue) && current == Some(*list) {
                        events.push(Happened::Cue(CueEvent::Playhead, *cue));
                    }
                }
                _ => {}
            }
        }
        events
    }

    /// What an event says of `cue`; a cue removed since is as it was then, `None` says nothing.
    pub fn facts(&self, cue: Option<CueId>) -> Facts {
        let Some(id) = cue else {
            return Facts::default();
        };
        let removed = || self.removed.get(&id).cloned();
        (self.workspace.find_cue(id).map(facts_of))
            .or_else(removed)
            .unwrap_or_else(|| Facts {
                id: upper(id),
                ..Facts::default()
            })
    }

    /// Notes what the active cues that `deletes` takes away are called: their stop is told after it.
    fn keep_facts(&mut self, deletes: &[Delete]) {
        if self.states.is_empty() && self.previewing.is_empty() {
            return;
        }
        for delete in deletes {
            let cues = match delete {
                Delete::Cue { id } => self.workspace.find_cue(*id).map(std::slice::from_ref),
                Delete::CueList { id } => (self.workspace.cue_lists.iter())
                    .find(|l| l.id == *id)
                    .map(|l| &l.cues[..]),
                _ => None,
            };
            for cue in openlab_core::descendants(cues.unwrap_or_default()) {
                if is_active(self.running_state(cue.id)) || self.previewing.contains(&cue.id) {
                    self.removed.insert(cue.id, facts_of(cue));
                }
            }
        }
    }

    /// A save-as or another file: the workspace may be a different one, which only a snapshot
    /// tells (a `document` message does not say what was opened).
    pub fn document(&mut self, document: &DocumentState) -> Applied {
        if document.path == self.document.path {
            let mut updates = Vec::new();
            if document.live_fade_preview != self.document.live_fade_preview {
                updates.push(Update::LiveFadePreview);
            }
            if document.always_audition != self.document.always_audition {
                updates.push(Update::AlwaysAudition);
            }
            self.document = document.clone();
            Applied::Updates(updates)
        } else {
            Applied::Resync
        }
    }

    /// A `video_outputs`: whether there is video output, and which audition windows are open.
    pub fn video_outputs(&mut self, video: Option<bool>, stages: &[StageEntry]) -> Applied {
        let before = self.all_windows_open();
        self.video = video;
        self.windows = (stages.iter())
            .filter(|s| s.audition_window)
            .map(|s| s.stage)
            .collect();
        Applied::Updates(if self.all_windows_open() == before {
            Vec::new()
        } else {
            vec![Update::AuditionMonitors]
        })
    }

    /// Every stage has its audition window open (none without a stage).
    fn all_windows_open(&self) -> bool {
        let stages = &self.workspace.stages;
        !stages.is_empty() && stages.iter().all(|s| self.windows.contains(&s.id))
    }

    /// Whether one of `cues`, or of those inside them, is auditioning.
    fn any_auditioning(&self, cues: &[Cue]) -> bool {
        !self.auditioning.is_empty()
            && openlab_core::descendants(cues).any(|c| self.auditioning.contains(&c.id))
    }

    /// Drops the active list if an edit removed it.
    fn forget_missing_lists(&mut self) {
        if let Some(active) = self.active
            && !self.workspace.cue_lists.iter().any(|l| l.id == active)
        {
            self.active = None;
        }
    }

    fn running_state(&self, id: CueId) -> Option<WireCueState> {
        self.states.get(&id).copied()
    }
}

/// Adds a cue a change is to tell of. One more than are told one by one is enough to know that they are
/// not: past it no more are kept, or thousands of cues in one change would take their number squared.
fn push_told(cues: &mut Vec<CueId>, cue: CueId) {
    if cues.len() <= MAX_CUE_UPDATES {
        push_unique(cues, cue);
    }
}

#[cfg(test)]
thread_local! {
    /// Items [`push_unique`] had to look through (a cost measure).
    static LOOKED_THROUGH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn push_unique<T: PartialEq>(items: &mut Vec<T>, item: T) {
    #[cfg(test)]
    LOOKED_THROUGH.set(LOOKED_THROUGH.get() + items.len());
    if !items.contains(&item) {
        items.push(item);
    }
}

fn facts_of(cue: &Cue) -> Facts {
    Facts {
        number: cue.number.clone().unwrap_or_default(),
        name: cue.display_name().to_string(),
        id: upper(cue.id),
        kind: kind_name(&cue.kind).to_owned(),
    }
}

/// Running or paused.
fn is_active(state: Option<WireCueState>) -> bool {
    is_running(state) || state == Some(WireCueState::Paused)
}

/// Where `id` is, or `None`. Iterative: a hostile show cannot overflow the stack.
fn locate(workspace: &Workspace, id: CueId) -> Option<Location> {
    for list in &workspace.cue_lists {
        // Each level: the cues still to visit, the group they are in, and how many were taken.
        let mut stack: Vec<(std::slice::Iter<'_, Cue>, Option<CueId>, usize)> =
            vec![(list.cues.iter(), None, 0)];
        while let Some((level, _, taken)) = stack.last_mut() {
            let Some(cue) = level.next() else {
                stack.pop();
                continue;
            };
            let index = *taken;
            *taken += 1;
            if cue.id == id {
                return Some(Location {
                    list: list.id,
                    groups: stack.iter().filter_map(|(_, g, _)| *g).collect(),
                    index,
                });
            }
            if let CueKind::Group { children, .. } = &cue.kind {
                stack.push((children.iter(), Some(cue.id), 0));
            }
        }
    }
    None
}

/// Collects the updates of one change, in order, without repeats: cue updates, then the root,
/// then playheads, then the dashboard.
#[derive(Default)]
struct Updates {
    ids: Vec<UpdateId>,
    root: bool,
    dashboard: bool,
}

impl Updates {
    fn cue(&mut self, id: CueId) {
        push_unique(&mut self.ids, UpdateId::Cue(id));
    }

    /// The groups around a cue (nearest first) and its list changed too.
    fn parents(&mut self, place: &Location) {
        for group in place.groups.iter().rev() {
            push_unique(&mut self.ids, UpdateId::Cue(*group));
        }
        push_unique(&mut self.ids, UpdateId::List(place.list));
    }

    fn finish(self) -> Vec<Update> {
        self.finish_with(Vec::new())
    }

    fn finish_with(self, playheads: Vec<Update>) -> Vec<Update> {
        let mut out: Vec<Update> = self.ids.into_iter().map(Update::Id).collect();
        if self.root {
            out.push(Update::Id(UpdateId::Root));
        }
        out.extend(playheads);
        if self.dashboard {
            out.push(Update::Dashboard);
        }
        out
    }
}

/// The dispatcher's view of the show: the copy, read-only.
pub struct MirrorShow<'a>(pub &'a Mirror);

impl MirrorShow<'_> {
    /// First cue, depth-first, for which `pick` says yes. Iterative: a hostile show cannot
    /// overflow the stack.
    fn find(&self, pick: impl Fn(&Cue) -> bool) -> Option<CueId> {
        let mut found = None;
        self.walk(|cue, _| {
            if pick(cue) {
                found = Some(cue.id);
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        found
    }

    /// Calls `visit` with every cue and its list, in workspace order (each list's cues depth
    /// first, a group before its children), until it breaks. Iterative.
    fn walk(&self, mut visit: impl FnMut(&Cue, &CueList) -> ControlFlow<()>) {
        for list in &self.0.workspace.cue_lists {
            for cue in openlab_core::descendants(&list.cues) {
                if visit(cue, list).is_break() {
                    return;
                }
            }
        }
    }

    /// The value `field` of `cue` reports.
    fn property_of(&self, cue: &Cue, field: CueField) -> Option<Value> {
        let id = cue.id;
        let state = self.0.running_state(id);
        Some(match field {
            switch if switch.is_switch() => {
                json!(writes::switch(&self.0.workspace, cue, switch)?)
            }
            CueField::Type => json!(kind_name(&cue.kind)),
            CueField::DefaultName => json!(cue.default_name()),
            CueField::DisplayName | CueField::ListName => json!(cue.display_name()),
            CueField::ColorName | CueField::LiveColorName => json!(cue.color.shared_name()),
            CueField::PreWaitElapsed => json!(self.0.progress(id, PRE_WAIT).0),
            CueField::PercentPreWaitElapsed => json!(self.0.progress(id, PRE_WAIT).1),
            CueField::PostWaitElapsed => json!(self.0.post_wait_progress(id).0),
            CueField::PercentPostWaitElapsed => json!(self.0.post_wait_progress(id).1),
            CueField::ActionElapsed => json!(self.0.action_progress(cue).0),
            CueField::PercentActionElapsed => json!(self.0.action_progress(cue).1),
            CueField::PostWait if self.0.shown_times(id).1.is_some() => {
                json!(self.0.shown_times(id).1?)
            }
            CueField::IsActionRunning => json!(matches!(
                state,
                Some(WireCueState::Running | WireCueState::Fading | WireCueState::Stopping)
            )),
            CueField::IsOverridden => json!(self.0.is_overridden(cue)),
            CueField::IsTailingOut => json!(self.0.tailing.contains(&id)),
            CueField::IsCrossfadingOut => json!(self.0.falling.contains(&id)),
            CueField::PlaylistCurrentCue | CueField::PlaylistCurrentCueId => {
                if !writes::writable(&self.0.workspace, id, field) {
                    return None;
                }
                let current = self.0.playlist_current(id);
                let current = current.and_then(|c| self.0.workspace.find_cue(c));
                json!(match (current, field) {
                    (None, _) => "none".to_owned(),
                    (Some(child), CueField::PlaylistCurrentCueId) => upper(child.id),
                    (Some(child), _) => child.number.clone().unwrap_or_default(),
                })
            }
            CueField::IsNextInPlaylist => {
                json!(self.0.playlist_next.values().any(|next| *next == id))
            }
            CueField::HasFileTargets => json!(self.0.file_target(cue).is_some()),
            CueField::HasCueTargets => json!(cue.kind.has_target()),
            CueField::AllowsEditingDuration => {
                json!(writes::takes(&self.0.workspace, cue, CueField::Duration))
            }
            CueField::FileTarget => json!(self.0.file_target(cue)?),
            CueField::Children
            | CueField::ChildrenShallow
            | CueField::ChildIds
            | CueField::ChildIdsShallow => cues_json(cue.children(), form_of(field)?),
            CueField::IsChildFlagged => match &cue.kind {
                CueKind::Group { children, .. } => json!(any_flagged(children)),
                _ => return None,
            },
            // Several of these: `cue_properties`.
            CueField::ValuesForKeys | CueField::ValuesForKeysWithArguments => return None,
            // The end of its file where none is set.
            CueField::EndTime => match writes::value(&self.0.workspace, cue, field) {
                None if cue.kind.has_media() => json!(self.0.files.get(&id)?.0?),
                set => set?,
            },
            CueField::Text => match &cue.kind {
                CueKind::Text { style, .. } => json!(style.text),
                _ => return None,
            },
            // Named by the message's arguments, which are taken into it before.
            CueField::Level(None) | CueField::SliderLevel(None) => return None,
            CueField::SliderLevels => {
                json!(writes::rows(&self.0.workspace, &cue.kind, 0)?.first()?)
            }
            CueField::Levels => {
                let file = self.0.files.get(&id).and_then(|(_, channels)| *channels);
                let rows = writes::inputs_of(cue, file)?;
                json!(writes::rows(&self.0.workspace, &cue.kind, rows)?)
            }
            CueField::Name => json!(cue.name),
            CueField::Number => json!(cue.number.as_deref().unwrap_or("")),
            CueField::Notes => json!(cue.notes),
            CueField::Duration | CueField::CurrentDuration
                if matches!(cue.kind, CueKind::Group { .. }) =>
            {
                json!(self.0.shown_times(id).0.unwrap_or(0.0))
            }
            CueField::Duration | CueField::CurrentDuration => {
                let played = self.0.lengths.get(&id).copied();
                json!(writes::action_length(&self.0.workspace, cue, played)?)
            }
            CueField::UniqueId => json!(upper(cue.id)),
            CueField::IsLoaded => json!(state == Some(WireCueState::Loaded)),
            CueField::IsRunning => json!(is_running(state)),
            CueField::IsPaused => json!(state == Some(WireCueState::Paused)),
            CueField::IsBroken => json!(state == Some(WireCueState::Broken)),
            CueField::IsAuditioning => json!(self.0.auditioning.contains(&id)),
            CueField::IsChildAuditioning => match &cue.kind {
                CueKind::Group { children, .. } => json!(self.0.any_auditioning(children)),
                _ => return None,
            },
            CueField::CartPosition => match cue.cart_position {
                Some(tile) => json!([tile.row, tile.column]),
                None => json!([0, 0]),
            },
            // A cue has no grid, and no playhead; a cart and a list answer for their own.
            CueField::CartRows
            | CueField::CartColumns
            | CueField::Playhead
            | CueField::PlayheadId => return None,
            CueField::PatchTargetId => match &cue.kind {
                CueKind::Fade { target_patch, .. } | CueKind::Reset { target_patch, .. } => {
                    json!(target_patch.map(|p| upper(p.0)).unwrap_or_default())
                }
                _ => return None,
            },
            CueField::CueTargetNumber | CueField::CueTargetId if !cue.kind.has_target() => {
                return None;
            }
            // One that is gone has no number, and its id is still what the cue is aimed at.
            CueField::CueTargetNumber => json!(
                (cue.kind.target())
                    .and_then(|t| self.0.workspace.target(t))
                    .and_then(|t| t.number())
                    .unwrap_or("")
            ),
            CueField::CueTargetId => json!(cue.kind.target().map_or("none".to_owned(), upper)),
            field => writes::value(&self.0.workspace, cue, field)?,
        })
    }

    fn list(&self, id: CueListId) -> Option<&CueList> {
        self.0.workspace.cue_lists.iter().find(|l| l.id == id)
    }
}

/// How the cues inside a group, list or cart are written out.
fn form_of(field: CueField) -> Option<Form> {
    Some(match field {
        CueField::Children => Form::Whole,
        CueField::ChildrenShallow => Form::Shallow,
        CueField::ChildIds => Form::Ids,
        CueField::ChildIdsShallow => Form::IdsShallow,
        _ => return None,
    })
}

fn cues_json(cues: &[Cue], form: Form) -> Value {
    Value::Array(cues.iter().map(|c| cue_json(c, form, 1)).collect())
}

fn list_json(list: &CueList, form: Form) -> Value {
    let mut object = match form {
        Form::Ids | Form::IdsShallow => json!({ "uniqueID": upper(list.id) }),
        Form::Whole | Form::Shallow => {
            let color = list.settings.color.shared_name();
            json!({
                "number": list.number.as_deref().unwrap_or(""),
                "uniqueID": upper(list.id),
                "colorName/live": color,
                "flagged": list.settings.flagged,
                "listName": list.name,
                "type": list_type(list),
                "colorName": color,
                "name": list.name,
                "armed": list.settings.armed,
            })
        }
    };
    if matches!(form, Form::Whole | Form::Ids)
        && let Some(object) = object.as_object_mut()
    {
        object.insert("cues".to_owned(), cues_json(&list.cues, form));
    }
    object
}

fn cue_json(cue: &Cue, form: Form, depth: usize) -> Value {
    let mut object = match form {
        Form::Ids | Form::IdsShallow => json!({ "uniqueID": upper(cue.id) }),
        Form::Whole | Form::Shallow => {
            let color = cue.color.shared_name();
            json!({
                "number": cue.number.as_deref().unwrap_or(""),
                "uniqueID": upper(cue.id),
                "colorName/live": color,
                "flagged": cue.flagged,
                "listName": cue.display_name(),
                "type": kind_name(&cue.kind),
                "colorName": color,
                "name": cue.name,
                "armed": cue.armed,
            })
        }
    };
    if matches!(form, Form::Whole | Form::Ids)
        && let Some(object) = object.as_object_mut()
    {
        let children: Vec<Value> = if depth < MAX_OBJECT_DEPTH {
            (cue.children().iter())
                .map(|child| cue_json(child, form, depth + 1))
                .collect()
        } else {
            Vec::new()
        };
        object.insert("cues".to_owned(), Value::Array(children));
    }
    object
}

const PRE_WAIT: Part = Part::Wait(WireWait::PreWait);
const POST_WAIT: Part = Part::Wait(WireWait::PostWait);

/// Whether one of `cues`, or of those inside them, is flagged.
fn any_flagged(cues: &[Cue]) -> bool {
    openlab_core::descendants(cues).any(|cue| cue.flagged)
}

fn list_type(list: &CueList) -> &'static str {
    if list.is_cart() { "Cart" } else { "Cue List" }
}

/// The cue's type as the cue objects name it. The names for kinds other than Audio, Group and
/// Cue List are ours (QLab's were not measured).
fn kind_name(kind: &CueKind) -> &'static str {
    match kind {
        CueKind::Audio { .. } => "Audio",
        CueKind::Fade { .. } => "Fade",
        CueKind::Group { .. } => "Group",
        CueKind::Start { .. } => "Start",
        CueKind::Stop { .. } => "Stop",
        CueKind::Pause { .. } => "Pause",
        CueKind::Load { .. } => "Load",
        CueKind::Reset { .. } => "Reset",
        CueKind::Devamp { .. } => "Devamp",
        CueKind::GoTo { .. } => "GoTo",
        CueKind::Arm { .. } => "Arm",
        CueKind::Disarm { .. } => "Disarm",
        CueKind::Target { .. } => "Target",
        CueKind::Wait { .. } => "Wait",
        CueKind::Memo => "Memo",
        CueKind::Network { .. } => "Network",
        CueKind::Video { .. } => "Video",
        CueKind::Text { .. } => "Text",
        CueKind::Timecode { .. } => "Timecode",
        CueKind::Midi { .. } => "MIDI",
        CueKind::Mic { .. } => "Mic",
    }
}

impl OscShow for MirrorShow<'_> {
    fn workspace_id(&self) -> WorkspaceId {
        self.0.workspace.id
    }

    fn workspace_name(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Owned(openlab_core::workspace_shown_name(
            &self.0.workspace.name,
            self.0.document.path.as_deref(),
        ))
    }

    fn access(&self) -> &OscAccess {
        self.0.access()
    }

    fn enabled(&self) -> bool {
        self.0.workspace.settings.osc_enabled
    }

    /// The list whose playhead moved last, else the main list (the first that is not a cart).
    fn active_list(&self) -> Option<CueListId> {
        let ws = &self.0.workspace;
        (self.0.active)
            .filter(|id| ws.has_playhead(*id))
            .or_else(|| ws.main_list())
    }

    /// The broadcasts can be behind.
    fn knows_place(&self) -> bool {
        false
    }

    fn cue_by_number(&self, number: &str) -> Option<CueId> {
        self.find(|c| c.number.as_deref() == Some(number))
    }

    fn cue_exists(&self, id: CueId) -> bool {
        self.0.workspace.find_cue(id).is_some()
    }

    fn cue_property(&self, id: CueId, field: CueField) -> Option<Value> {
        self.property_of(self.0.workspace.find_cue(id)?, field)
    }

    fn cue_properties(
        &self,
        id: CueId,
        fields: &[(String, CueField)],
    ) -> Option<Map<String, Value>> {
        // One look through the show for all of them.
        let cue = self.0.workspace.find_cue(id)?;
        let value = |(name, field): &(String, CueField)| {
            self.property_of(cue, *field).map(|v| (name.clone(), v))
        };
        Some(fields.iter().filter_map(value).collect())
    }

    fn live_fade_preview(&self) -> bool {
        self.0.document.live_fade_preview
    }

    fn show_mode(&self) -> bool {
        self.0.document.show_mode
    }

    fn always_audition(&self) -> bool {
        self.0.document.always_audition
    }

    fn audition_windows(&self) -> Option<bool> {
        // Not told yet, or never: with no stage host the engine would refuse without a word here.
        (self.0.video == Some(true)).then(|| self.0.all_windows_open())
    }

    fn list_auditions(&self, list: CueListId) -> bool {
        (self.0.workspace.cue_lists.iter()).any(|l| l.id == list && self.0.any_auditioning(&l.cues))
    }

    fn osc_control(&self, path: &str) -> Option<openlab_core::OscControlAction> {
        self.0.workspace.settings.osc_controls.action_of(path)
    }

    fn osc_capture(&self) -> Option<u64> {
        self.0.document.osc_capture
    }

    fn playlist_child(&self, group: CueId, field: CueField, text: &str) -> Option<CueId> {
        writes::playlist_child(&self.0.workspace, group, field, text)
    }

    fn new_target(&self, id: CueId, field: CueField, text: &str) -> Option<Option<CueId>> {
        writes::new_target(&self.0.workspace, id, field, text)
    }

    fn worked_out(&self, id: CueId, field: CueField, to: Setting) -> Option<CueProperty> {
        writes::worked_out(&self.0.workspace, id, field, to)
    }

    fn has_folder(&self) -> bool {
        self.0.document.path.is_some()
    }

    fn writable(&self, id: CueId, field: CueField) -> bool {
        writes::writable(&self.0.workspace, id, field)
    }

    fn writes_take_effect(&self, id: CueId, field: CueField) -> bool {
        writes::writes_take_effect(&self.0.workspace, id, field)
    }

    fn top_level_list(&self, cue: CueId) -> Option<CueListId> {
        writes::top_level_list(&self.0.workspace, cue)
    }

    fn playhead(&self, list: CueListId) -> Option<CueId> {
        self.0.playheads.get(&list).copied().flatten()
    }

    fn list_name(&self, list: CueListId) -> Option<String> {
        self.0
            .workspace
            .cue_lists
            .iter()
            .find(|l| l.id == list)
            .map(|l| l.name.clone())
    }

    fn list_by_number(&self, number: &str) -> Option<CueListId> {
        self.0
            .workspace
            .cue_lists
            .iter()
            .find(|l| l.number.as_deref() == Some(number))
            .map(|l| l.id)
    }

    fn list_number(&self, list: CueListId) -> Option<String> {
        self.0
            .workspace
            .cue_lists
            .iter()
            .find(|l| l.id == list)?
            .number
            .clone()
    }

    fn list_property(&self, list: CueListId, field: CueField) -> Option<Value> {
        let list = self.list(list)?;
        let settings = &list.settings;
        Some(match field {
            CueField::Type => json!(list_type(list)),
            CueField::DisplayName | CueField::ListName => json!(list.name),
            CueField::ColorName | CueField::LiveColorName => json!(settings.color.shared_name()),
            CueField::Children
            | CueField::ChildrenShallow
            | CueField::ChildIds
            | CueField::ChildIdsShallow => cues_json(&list.cues, form_of(field)?),
            CueField::IsChildFlagged => json!(any_flagged(&list.cues)),
            CueField::Notes => json!(settings.notes),
            CueField::Armed => json!(settings.armed),
            CueField::Flagged => json!(settings.flagged),
            CueField::Playhead | CueField::PlayheadId => {
                if list.cart.is_some() {
                    return None;
                }
                let cue = self
                    .playhead(list.id)
                    .and_then(|cue| self.0.workspace.find_cue(cue));
                json!(match cue {
                    None => "none".to_owned(),
                    Some(cue) if field == CueField::PlayheadId => upper(cue.id),
                    Some(cue) => cue.number.clone().unwrap_or_default(),
                })
            }
            _ => return None,
        })
    }

    fn cart_grid(&self, list: CueListId) -> Option<openlab_core::CartGrid> {
        self.0
            .workspace
            .cue_lists
            .iter()
            .find(|l| l.id == list)?
            .cart
    }

    fn running_cues(&self, include_paused: bool) -> Vec<CueId> {
        let mut found = Vec::new();
        self.walk(|cue, _| {
            let state = self.0.running_state(cue.id);
            if is_running(state) || (include_paused && state == Some(WireCueState::Paused)) {
                found.push(cue.id);
            }
            ControlFlow::Continue(())
        });
        found
    }

    fn visit_targets(&self, visit: &mut dyn FnMut(Target, &str) -> ControlFlow<()>) {
        for list in &self.0.workspace.cue_lists {
            let number = list.number.as_deref().unwrap_or("");
            if visit(Target::List(list.id), number).is_break() {
                return;
            }
            for cue in openlab_core::descendants(&list.cues) {
                if visit(Target::Cue(cue.id), cue.number.as_deref().unwrap_or("")).is_break() {
                    return;
                }
            }
        }
    }

    fn cue_object(&self, id: CueId, form: Form) -> Option<Value> {
        self.0.workspace.find_cue(id).map(|c| cue_json(c, form, 0))
    }

    fn cue_lists_object(&self, form: Form) -> Value {
        let lists = self.0.workspace.cue_lists.iter();
        Value::Array(lists.map(|list| list_json(list, form)).collect())
    }

    fn base_path(&self) -> String {
        let folder = (self.0.document.path.as_deref()).and_then(|p| Path::new(p).parent());
        folder.map_or_else(String::new, |f| f.to_string_lossy().into_owned())
    }

    fn go_window(&self) -> f64 {
        (self.0.live.as_ref()).map_or(0.0, |live| live.go_windows.left(live.doc))
    }
}

#[cfg(test)]
mod tests {
    use openlab_core::protocol::{CueStateEntry, PlayheadEntry};
    use openlab_core::{
        ContinueMode, CueColor, GroupMode, SecondTrigger, TransportHotkeys, Triggers,
        WorkspaceSettings,
    };
    use uuid::Uuid;

    use super::*;

    fn cue_id(n: u128) -> CueId {
        CueId(Uuid::from_u128(n))
    }

    fn list_id() -> CueListId {
        CueListId(Uuid::from_u128(900))
    }

    fn cue(n: u128) -> Cue {
        Cue {
            id: cue_id(n),
            number: Some(n.to_string()),
            name: format!("cue {n}"),
            notes: String::new(),
            notes_runs: Vec::new(),
            color: CueColor::None,
            second_color: CueColor::None,
            flagged: false,
            armed: true,
            auto_load: false,
            skip_if_disarmed: false,
            pre_wait: 0.0,
            post_wait: 0.0,
            continue_mode: ContinueMode::DoNotContinue,
            triggers: Triggers {
                midi: Default::default(),
                hotkey: None,
                hotkey_enabled: true,
                wall_clock: Default::default(),
                timecode: Default::default(),
            },
            second_trigger: SecondTrigger::Nothing,
            second_trigger_on_release: false,
            fade_and_stop_others: openlab_core::FadeAndStopOthers::default(),
            duck_others: openlab_core::DuckOthers::default(),
            cart_position: None,
            kind: CueKind::Memo,
        }
    }

    fn group(n: u128, children: Vec<Cue>) -> Cue {
        let mut c = cue(n);
        c.kind = CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children,
        };
        c
    }

    fn mirror(cues: u128) -> Mirror {
        let workspace = Workspace {
            midi_patches: Vec::new(),
            input_patches: Vec::new(),
            id: WorkspaceId(Uuid::from_u128(1)),
            name: "t".into(),
            settings: WorkspaceSettings {
                midi_controls: Default::default(),
                log_midi_in: false,
                log_midi_out: false,
                audition: openlab_core::AuditionOutputs::default(),
                min_go_interval: 0.0,
                panic_duration: 0.1,
                osc_access: OscAccess::default(),
                output_max_db: 12.0,
                output_min_db: -60.0,
                hotkeys: TransportHotkeys::default(),
                osc_controls: Default::default(),
                auto_number_increment: 1.0,
                new_cues_auto_load: false,
                auto_number_new_cues: true,
                lock_playhead: true,
                go_needs_key_up: false,
                autosave: true,
                backup_automatically: true,
                backup_before_saving: true,
                rotate_backups: true,
                osc_port: 53000,
                osc_text_port: 53535,
                active_cues_newest_top: false,
                osc_enabled: true,
                copy_media_on_add: true,
                log_osc_in: false,
                log_osc_out: false,
                cue_list_row_size: Default::default(),
                cart_tile_size: Default::default(),
                toolbox_order: Vec::new(),
                open_cue: None,
                open_cue_on: false,
                close_cue: None,
                close_cue_on: false,
                cue_templates: Default::default(),
            },
            patches: vec![],
            network_patches: vec![],
            routes: Vec::new(),
            stages: Vec::new(),
            show_mode: false,
            cue_lists: vec![CueList {
                number: None,
                id: list_id(),
                name: "Main".into(),
                cues: (1..=cues).map(cue).collect(),
                timecode: Default::default(),
                cart: None,
                settings: Default::default(),
            }],
        };
        Mirror::from_snapshot(Snapshot {
            revision: 0,
            runtime_seq: 0,
            document: DocumentState {
                midi_capture: None,
                path: None,
                dirty: false,
                can_undo: false,
                can_redo: false,
                undo_name: None,
                redo_name: None,
                show_mode: false,
                live_fade_preview: false,
                osc_capture: None,
                always_audition: false,
                network_held_back: Vec::new(),
            },
            workspace,
            cue_states: vec![],
            problems: vec![],
            group_warnings: vec![],
            playheads: vec![PlayheadEntry {
                list: list_id(),
                cue: Some(cue_id(1)),
                rev: 1,
            }],
            active_list: Some(list_id()),
            previewing: vec![],
            previews_fading: Vec::new(),
            played: vec![],
            playlist_next: vec![],
            warnings: vec![],
            media_durations: vec![],
            shown_times: Vec::new(),
            auditioning: Vec::new(),
        })
    }

    fn upsert(n: u128, index: u64) -> Upsert {
        Upsert::Cue {
            list: list_id(),
            parent: None,
            index,
            cue: Box::new(cue(n)),
        }
    }

    fn upserts(range: std::ops::RangeInclusive<u128>) -> Vec<Upsert> {
        range
            .map(|i| upsert(i, u64::try_from(i - 1).unwrap_or(0)))
            .collect()
    }

    fn id(n: u128) -> Update {
        Update::Id(UpdateId::Cue(cue_id(n)))
    }

    fn list() -> Update {
        Update::Id(UpdateId::List(list_id()))
    }

    fn root() -> Update {
        Update::Id(UpdateId::Root)
    }

    fn state(n: u128, state: WireCueState) -> RuntimeChange {
        RuntimeChange::CueState {
            cue: cue_id(n),
            state,
            reason: None,
            tailing: false,
            crossfade: None,
        }
    }

    #[test]
    fn revisions_are_stale_applied_or_a_gap() {
        let mut m = mirror(2);
        assert_eq!(m.model_changed(0, &[], &[]), Applied::Stale);
        assert_eq!(m.model_changed(2, &[], &[]), Applied::Resync);
        assert_eq!(m.model_changed(1, &[], &[]), Applied::Updates(vec![]));
        assert_eq!(m.model_changed(1, &[], &[]), Applied::Stale);
        assert_eq!(m.model_changed(2, &[], &[]), Applied::Updates(vec![]));
    }

    #[test]
    fn an_edit_is_one_cue_update_and_a_change_of_shape_reaches_the_list_and_the_root() {
        let mut m = mirror(2);
        // The cue is there and stays: only its properties changed.
        assert_eq!(
            m.model_changed(1, &[upsert(1, 0)], &[]),
            Applied::Updates(vec![id(1)])
        );
        // A cue that was not there: the cue, its list, the root, the dashboard.
        assert_eq!(
            m.model_changed(2, &[upsert(3, 2)], &[]),
            Applied::Updates(vec![id(3), list(), root(), Update::Dashboard])
        );
        // A delete of one that is there; of one that is not, nothing about the shape.
        assert_eq!(
            m.model_changed(3, &[], &[Delete::Cue { id: cue_id(3) }]),
            Applied::Updates(vec![id(3), list(), root(), Update::Dashboard])
        );
        assert_eq!(
            m.model_changed(4, &[], &[Delete::Cue { id: cue_id(77) }]),
            Applied::Updates(vec![id(77)])
        );
        // A move is a delete and an upsert of the same cue: one cue update, and the shape.
        assert_eq!(
            m.model_changed(5, &[upsert(1, 1)], &[Delete::Cue { id: cue_id(1) }]),
            Applied::Updates(vec![id(1), list(), root(), Update::Dashboard])
        );
        // Patches and settings have no QLab counterpart: nothing is sent.
        let patch = Delete::Patch {
            id: openlab_core::PatchId(Uuid::from_u128(5)),
        };
        assert_eq!(m.model_changed(6, &[], &[patch]), Applied::Updates(vec![]));
        // A cue list that went is a change of the root.
        assert_eq!(
            m.model_changed(
                7,
                &[],
                &[Delete::CueList {
                    id: CueListId(Uuid::from_u128(4242))
                }]
            ),
            Applied::Updates(vec![root()])
        );
    }

    #[test]
    fn a_cue_inside_groups_reports_every_group_around_it_nearest_first() {
        let mut m = mirror(0);
        m.workspace.cue_lists[0].cues = vec![group(10, vec![group(11, vec![cue(12)])])];
        let new = Upsert::Cue {
            list: list_id(),
            parent: Some(cue_id(11)),
            index: 1,
            cue: Box::new(cue(13)),
        };
        assert_eq!(
            m.model_changed(1, &[new], &[]),
            Applied::Updates(vec![
                id(13),
                id(11),
                id(10),
                list(),
                root(),
                Update::Dashboard
            ])
        );
        let Applied::Updates(running) = m.runtime(1, &[state(12, WireCueState::Running)]) else {
            panic!("not applied")
        };
        assert_eq!(
            running,
            vec![id(12), id(11), id(10), list(), root(), Update::Dashboard]
        );
    }

    #[test]
    fn more_than_the_cap_of_cue_updates_become_one_root_update() {
        let n = MAX_CUE_UPDATES as u128;
        let mut m = mirror(n + 8);
        let Applied::Updates(updates) = m.model_changed(1, &upserts(1..=n), &[]) else {
            panic!("not applied")
        };
        // The edits of existing cues are one update each: no shape change, no root.
        assert_eq!(updates.len(), MAX_CUE_UPDATES);
        assert_eq!(
            m.model_changed(2, &upserts(1..=n + 1), &[]),
            Applied::Updates(vec![root(), Update::Dashboard])
        );
        // Many state changes at once likewise.
        let changes: Vec<RuntimeChange> = (1..=n + 1)
            .map(|i| state(i, WireCueState::Running))
            .collect();
        assert_eq!(
            m.runtime(1, &changes),
            Applied::Updates(vec![root(), Update::Dashboard])
        );
    }

    /// A Stop All over thousands of cues: each costs the same however many there are, and what is sent
    /// goes by how many different cues changed, up to the cap and past it.
    #[test]
    fn cues_changing_state_at_once_cost_by_their_number() {
        let looked_through = |n: u128| {
            let mut m = mirror(n);
            let running: Vec<_> = (1..=n).map(|i| state(i, WireCueState::Running)).collect();
            m.runtime(1, &running);
            let stopped: Vec<_> = (1..=n).map(|i| state(i, WireCueState::Idle)).collect();
            LOOKED_THROUGH.set(0);
            assert_eq!(m.runtime(2, &stopped), Applied::Updates(vec![root()]));
            assert!(m.states.is_empty(), "every one is taken in");
            LOOKED_THROUGH.get()
        };
        for n in [1000, 4000] {
            let count = looked_through(n);
            assert!(count <= n as usize * (MAX_CUE_UPDATES + 1), "{n}: {count}");
        }
        // As many as are told one by one, each twice: all of them, in the order they first came.
        let n = MAX_CUE_UPDATES as u128;
        let mut m = mirror(n + 1);
        let back = (1..=n).rev().map(|i| state(i, WireCueState::Loaded));
        let twice: Vec<_> = back.clone().chain(back).collect();
        let mut told: Vec<_> = (1..=n).rev().map(id).collect();
        told.insert(1, list());
        told.push(root());
        assert_eq!(m.runtime(1, &twice), Applied::Updates(told));
    }

    #[test]
    fn an_edit_that_does_not_apply_is_a_resync_and_the_revision_stays() {
        let mut m = mirror(1);
        let bad = Upsert::Cue {
            list: CueListId(Uuid::from_u128(12345)),
            parent: None,
            index: 0,
            cue: Box::new(cue(9)),
        };
        assert_eq!(m.model_changed(1, &[bad], &[]), Applied::Resync);
        assert_eq!(m.revision, 0);
    }

    #[test]
    fn runtime_seq_and_playheads_send_a_playhead_update_and_the_dashboard() {
        let mut m = mirror(2);
        let head = |cue| RuntimeChange::Playhead {
            list: list_id(),
            cue,
            rev: 1,
            active: true,
            by: None,
        };
        let moved = |cue| {
            Applied::Updates(vec![
                Update::Playhead {
                    list: list_id(),
                    cue,
                },
                Update::Dashboard,
            ])
        };
        assert_eq!(m.runtime(0, &[]), Applied::Stale);
        assert_eq!(m.runtime(2, &[]), Applied::Resync);
        // The playhead was on cue 1 in the snapshot: staying there says nothing.
        assert_eq!(
            m.runtime(1, &[head(Some(cue_id(1)))]),
            Applied::Updates(vec![])
        );
        assert_eq!(
            m.runtime(2, &[head(Some(cue_id(2)))]),
            moved(Some(cue_id(2)))
        );
        assert_eq!(
            m.runtime(3, &[head(Some(cue_id(2)))]),
            Applied::Updates(vec![])
        );
        // Past the end: a playhead update with no cue.
        assert_eq!(m.runtime(4, &[head(None)]), moved(None));
    }

    #[test]
    fn a_start_sends_the_dashboard_but_pause_resume_and_finish_do_not() {
        let mut m = mirror(2);
        let cue_updates = vec![id(1), list(), root()];
        let with_dashboard = [cue_updates.clone(), vec![Update::Dashboard]].concat();
        let step = |m: &mut Mirror, seq, to| m.runtime(seq, &[state(1, to)]);
        assert_eq!(
            step(&mut m, 1, WireCueState::Running),
            Applied::Updates(with_dashboard.clone())
        );
        assert_eq!(
            step(&mut m, 2, WireCueState::Paused),
            Applied::Updates(cue_updates.clone())
        );
        assert_eq!(
            step(&mut m, 3, WireCueState::Running),
            Applied::Updates(cue_updates.clone())
        );
        assert_eq!(
            step(&mut m, 4, WireCueState::Idle),
            Applied::Updates(cue_updates.clone())
        );
        // A pre-wait is a start too; a load is not.
        assert_eq!(
            step(&mut m, 5, WireCueState::Loaded),
            Applied::Updates(cue_updates)
        );
        assert_eq!(
            step(&mut m, 6, WireCueState::PreWaiting),
            Applied::Updates(with_dashboard)
        );
    }

    #[test]
    fn cue_states_and_playheads_in_one_change_come_cues_first_and_the_dashboard_last() {
        let mut m = mirror(2);
        let head = RuntimeChange::Playhead {
            list: list_id(),
            cue: Some(cue_id(2)),
            rev: 1,
            active: true,
            by: None,
        };
        assert_eq!(
            m.runtime(
                1,
                &[
                    head,
                    state(1, WireCueState::Running),
                    state(1, WireCueState::Running)
                ]
            ),
            Applied::Updates(vec![
                id(1),
                list(),
                root(),
                Update::Playhead {
                    list: list_id(),
                    cue: Some(cue_id(2))
                },
                Update::Dashboard
            ])
        );
    }

    #[test]
    fn a_document_with_another_path_is_a_resync() {
        let mut m = mirror(1);
        let doc = |path: Option<&str>, dirty| DocumentState {
            midi_capture: None,
            path: path.map(Into::into),
            dirty,
            can_undo: false,
            can_redo: false,
            undo_name: None,
            redo_name: None,
            show_mode: false,
            live_fade_preview: false,
            osc_capture: None,
            always_audition: false,
            network_held_back: Vec::new(),
        };
        assert_eq!(m.document(&doc(None, true)), Applied::Updates(vec![]));
        assert_eq!(m.document(&doc(Some("/a"), false)), Applied::Resync);
    }

    #[test]
    fn a_replacement_reports_the_root_and_the_moved_playheads() {
        let old = mirror(2);
        assert!(old.updates_to(&mirror(2)).is_empty());
        let mut changed = mirror(3);
        changed.playheads.insert(list_id(), Some(cue_id(3)));
        assert_eq!(
            old.updates_to(&changed),
            vec![
                root(),
                Update::Playhead {
                    list: list_id(),
                    cue: Some(cue_id(3))
                },
                Update::Dashboard
            ]
        );
    }

    #[test]
    fn lookups_walk_groups_in_tree_order() {
        let mut m = mirror(2);
        let mut child = cue(11);
        child.number = Some("2".into());
        m.workspace.cue_lists[0]
            .cues
            .insert(0, group(10, vec![child]));
        let show = MirrorShow(&m);
        // The group's child comes before the later cue numbered "2".
        assert_eq!(show.cue_by_number("2"), Some(cue_id(11)));
        assert_eq!(show.cue_by_number("1"), Some(cue_id(1)));
        assert_eq!(show.cue_by_number("nope"), None);
        assert!(show.cue_exists(cue_id(11)));
        assert_eq!(show.active_list(), Some(list_id()));
        // Only a cue directly in a list can have the playhead.
        assert_eq!(show.top_level_list(cue_id(10)), Some(list_id()));
        assert_eq!(show.top_level_list(cue_id(11)), None);
    }

    fn two_lists() -> Mirror {
        let mut m = mirror(2);
        m.workspace.cue_lists.push(CueList {
            number: None,
            id: CueListId(Uuid::from_u128(901)),
            name: "Second".into(),
            cues: vec![cue(20)],
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        });
        m
    }

    #[test]
    fn the_active_list_is_the_one_whose_playhead_moved_last() {
        let mut m = two_lists();
        let second = CueListId(Uuid::from_u128(901));
        assert_eq!(MirrorShow(&m).active_list(), Some(list_id()));
        m.runtime(
            1,
            &[RuntimeChange::Playhead {
                list: second,
                cue: Some(cue_id(20)),
                rev: 1,
                active: true,
                by: None,
            }],
        );
        assert_eq!(MirrorShow(&m).active_list(), Some(second));
        // A list that is deleted is no longer active.
        m.model_changed(1, &[], &[Delete::CueList { id: second }]);
        assert_eq!(MirrorShow(&m).active_list(), Some(list_id()));
    }

    /// `/go` stays on the main list when another list is put first or a new one's playhead is first
    /// heard of, and when a trigger of another list moves that list's playhead.
    #[test]
    fn go_stays_on_its_list_when_lists_are_reordered_added_or_triggered() {
        let mut m = two_lists();
        let second = CueListId(Uuid::from_u128(901));
        let new = CueListId(Uuid::from_u128(902));
        let mut ws = m.workspace.clone();
        let add = openlab_core::Command::AddCueList {
            index: 0,
            id: new,
            name: "New".into(),
        };
        ws.apply(add.clone()).unwrap();
        let (upserts, deletes) = openlab_core::model_changes(&ws, &add.footprint());
        m.model_changed(1, &upserts, &deletes);
        let head = |list, cue, active| RuntimeChange::Playhead {
            list,
            cue,
            rev: 1,
            active,
            by: None,
        };
        m.runtime(1, &[head(new, None, false)]);
        m.runtime(2, &[head(second, Some(cue_id(20)), false)]);
        assert_eq!(MirrorShow(&m).active_list(), Some(list_id()));
    }

    /// A cart has no playhead: first in the order, or said to be active, it is passed over for the
    /// main list.
    #[test]
    fn a_cart_is_never_the_active_list() {
        let mut m = two_lists();
        let cart = CueListId(Uuid::from_u128(950));
        m.workspace.cue_lists.insert(
            0,
            CueList {
                number: None,
                id: cart,
                name: "Cart".into(),
                cues: vec![],
                timecode: Default::default(),
                cart: Some(openlab_core::CartGrid::default()),
                settings: Default::default(),
            },
        );
        assert_eq!(MirrorShow(&m).active_list(), Some(list_id()));
        m.active = Some(cart);
        assert_eq!(MirrorShow(&m).active_list(), Some(list_id()));
    }

    #[test]
    fn running_cues_follow_the_run_states_in_workspace_order() {
        let mut m = two_lists();
        m.runtime(
            1,
            &[
                state(20, WireCueState::Running),
                state(2, WireCueState::Paused),
                state(1, WireCueState::PostWaiting),
            ],
        );
        let show = MirrorShow(&m);
        assert_eq!(show.running_cues(false), vec![cue_id(1), cue_id(20)]);
        assert_eq!(
            show.running_cues(true),
            vec![cue_id(1), cue_id(2), cue_id(20)]
        );
        let flag = |n, field| show.cue_property(cue_id(n), field);
        assert_eq!(flag(1, CueField::IsRunning), Some(json!(true)));
        assert_eq!(flag(2, CueField::IsRunning), Some(json!(false)));
        assert_eq!(flag(2, CueField::IsPaused), Some(json!(true)));
        assert_eq!(flag(1, CueField::IsBroken), Some(json!(false)));
        assert_eq!(
            flag(1, CueField::UniqueId),
            Some(json!("00000000-0000-0000-0000-000000000001"))
        );
    }

    #[test]
    fn a_snapshots_cue_states_are_kept() {
        let base = mirror(1);
        let m = Mirror::from_snapshot(Snapshot {
            revision: 0,
            runtime_seq: 0,
            document: base.document.clone(),
            workspace: base.workspace.clone(),
            cue_states: vec![CueStateEntry {
                cue: cue_id(1),
                state: WireCueState::Broken,
                reason: None,
                tailing: false,
                crossfade: None,
            }],
            problems: vec![],
            group_warnings: vec![],
            playheads: vec![],
            active_list: None,
            previewing: vec![],
            previews_fading: Vec::new(),
            played: vec![],
            playlist_next: vec![],
            warnings: vec![],
            media_durations: vec![],
            shown_times: Vec::new(),
            auditioning: Vec::new(),
        });
        let show = MirrorShow(&m);
        assert_eq!(
            show.cue_property(cue_id(1), CueField::IsBroken),
            Some(json!(true))
        );
    }

    #[test]
    fn cue_objects_and_cue_lists_have_the_captured_fields_and_nest_groups() {
        let mut m = two_lists();
        m.workspace.cue_lists[0].cues[0] = group(1, vec![cue(5)]);
        let show = MirrorShow(&m);
        let object = show.cue_object(cue_id(1), Form::Whole).unwrap();
        let keys: Vec<&str> = object
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for key in [
            "number",
            "uniqueID",
            "cues",
            "colorName/live",
            "flagged",
            "listName",
            "type",
            "colorName",
            "name",
            "armed",
        ] {
            assert!(keys.contains(&key), "missing {key}");
        }
        assert_eq!(object["type"], "Group");
        assert_eq!(object["cues"][0]["number"], "5");
        let lists = show.cue_lists_object(Form::Whole);
        assert_eq!(lists.as_array().unwrap().len(), 2);
        assert_eq!(lists[0]["type"], "Cue List");
        assert_eq!(lists[0]["number"], "");
        assert_eq!(lists[0]["cues"][0]["cues"][0]["name"], "cue 5");
        assert_eq!(lists[1]["cues"][0]["number"], "20");
    }

    /// What a remote shows of a cue, each kind of value once in the form the dictionary gives it.
    #[test]
    fn what_a_cue_is_reads_in_the_dictionarys_form() {
        let mut m = mirror(3);
        m.document.path = Some("/shows/Hamlet/Hamlet.openlab".into());
        let cues = &mut m.workspace.cue_lists[0].cues;
        let mut inner = cue(11);
        inner.flagged = true;
        inner.color = CueColor::LightBlue;
        cues[0] = group(1, vec![group(10, vec![inner])]);
        cues[1].name = String::new();
        cues[1].continue_mode = ContinueMode::AutoFollow;
        cues[1].kind = text_of("First line\nSecond");
        m.workspace.cue_lists[0].settings.color = CueColor::DarkRed;
        let show = MirrorShow(&m);
        let read = |n, field| show.cue_property(cue_id(n), field);
        assert_eq!(read(1, CueField::Type), Some(json!("Group")));
        assert_eq!(read(2, CueField::DefaultName), Some(json!("First line")));
        assert_eq!(read(2, CueField::ListName), Some(json!("First line")));
        assert_eq!(read(3, CueField::DefaultName), Some(json!("")));
        assert_eq!(read(3, CueField::DisplayName), Some(json!("cue 3")));
        assert_eq!(read(11, CueField::ColorName), Some(json!("sky blue")));
        assert_eq!(read(2, CueField::ContinueMode), Some(json!(2)));
        assert_eq!(read(1, CueField::IsChildFlagged), Some(json!(true)));
        assert_eq!(read(3, CueField::IsChildFlagged), None);
        assert_eq!(read(3, CueField::HasFileTargets), Some(json!(false)));
        assert_eq!(read(3, CueField::HasCueTargets), Some(json!(false)));
        assert_eq!(read(3, CueField::FileTarget), None);
        let id = |n| upper(cue_id(n));
        assert_eq!(
            read(1, CueField::ChildIds),
            Some(json!([
                {"uniqueID": id(10), "cues": [{"uniqueID": id(11), "cues": []}]}
            ]))
        );
        assert_eq!(
            read(1, CueField::ChildIdsShallow),
            Some(json!([{"uniqueID": id(10)}]))
        );
        let whole = read(1, CueField::Children).unwrap();
        assert_eq!(whole[0]["cues"][0]["colorName"], json!("sky blue"));
        let shallow = read(1, CueField::ChildrenShallow).unwrap();
        assert_eq!(shallow[0]["name"], json!("cue 10"));
        assert!(shallow[0].get("cues").is_none());
        assert_eq!(read(3, CueField::Children), Some(json!([])));
        // The list itself, named by its id.
        let list = |field| show.list_property(list_id(), field);
        assert_eq!(list(CueField::Type), Some(json!("Cue List")));
        assert_eq!(list(CueField::ColorName), Some(json!("crimson")));
        assert_eq!(list(CueField::IsChildFlagged), Some(json!(true)));
        let ids = list(CueField::ChildIdsShallow).unwrap();
        assert_eq!(ids.as_array().unwrap().len(), 3);
    }

    /// A cue's file is read as its whole path, wherever the show lies; none reads empty.
    #[test]
    fn a_file_target_reads_as_the_whole_path() {
        let mut m = mirror(1);
        m.workspace.cue_lists[0].cues[0].kind = video_of(Some("audio/../a.mov"));
        let read = |m: &Mirror| MirrorShow(m).cue_property(cue_id(1), CueField::FileTarget);
        assert_eq!(read(&m), Some(json!("a.mov")));
        m.document.path = Some("/shows/Hamlet.openlab".into());
        assert_eq!(read(&m), Some(json!("/shows/a.mov")));
        m.workspace.cue_lists[0].cues[0].kind = video_of(None);
        assert_eq!(read(&m), Some(json!("")));
    }

    /// The state words follow the engine's broadcasts, and the Override Controls its switches.
    #[test]
    fn state_words_follow_what_the_engine_says() {
        let mut m = mirror(2);
        let off = Arc::new(AtomicU16::new(0));
        m.follow(Followed {
            doc: DocId(0),
            progress: Arc::default(),
            overrides_off: off.clone(),
            go_windows: Arc::default(),
            playlist_currents: Arc::default(),
        });
        let is = |m: &Mirror, n, field| {
            MirrorShow(m).cue_property(cue_id(n), field) == Some(json!(true))
        };
        m.runtime(1, &[state(1, WireCueState::PreWaiting)]);
        assert!(!is(&m, 1, CueField::IsActionRunning) && is(&m, 1, CueField::IsRunning));
        m.runtime(2, &[state(1, WireCueState::Running)]);
        assert!(is(&m, 1, CueField::IsActionRunning));
        let tail = RuntimeChange::CueState {
            cue: cue_id(1),
            state: WireCueState::Idle,
            reason: None,
            tailing: true,
            crossfade: None,
        };
        m.runtime(3, &[tail]);
        assert!(is(&m, 1, CueField::IsTailingOut) && !is(&m, 1, CueField::IsActionRunning));
        m.runtime(4, &[state(1, WireCueState::Idle)]);
        assert!(!is(&m, 1, CueField::IsTailingOut));
        let falls = RuntimeChange::CueState {
            cue: cue_id(1),
            state: WireCueState::Running,
            reason: None,
            tailing: false,
            crossfade: Some(openlab_core::protocol::WireCrossfade::Out),
        };
        m.runtime(5, &[falls]);
        assert!(is(&m, 1, CueField::IsCrossfadingOut));
        m.runtime(6, &[state(1, WireCueState::Running)]);
        assert!(!is(&m, 1, CueField::IsCrossfadingOut));
        let next = |cue| RuntimeChange::PlaylistNext {
            group: cue_id(9),
            cue,
        };
        m.runtime(7, &[next(Some(cue_id(2)))]);
        assert!(is(&m, 2, CueField::IsNextInPlaylist) && !is(&m, 1, CueField::IsNextInPlaylist));
        m.runtime(8, &[next(None)]);
        assert!(!is(&m, 2, CueField::IsNextInPlaylist));

        m.workspace.cue_lists[0].cues[0].kind = CueKind::Midi {
            patch: None,
            message: Default::default(),
        };
        off.store(OverrideSwitch::MscOutput.bit(), Ordering::SeqCst);
        assert!(!is(&m, 1, CueField::IsOverridden));
        off.store(OverrideSwitch::MidiOutput.bit(), Ordering::SeqCst);
        assert!(is(&m, 1, CueField::IsOverridden) && !is(&m, 2, CueField::IsOverridden));
    }

    /// Elapsed times are the last progress's, 0 for what does not run, and never what the time before left.
    #[test]
    fn elapsed_times_are_the_last_progress_and_end_with_the_cue() {
        let mut m = mirror(2);
        let progress = Arc::new(LatestProgress::default());
        m.follow(Followed {
            doc: DocId(3),
            progress: progress.clone(),
            overrides_off: Arc::default(),
            go_windows: Arc::default(),
            playlist_currents: Arc::default(),
        });
        let read = |m: &Mirror, n, field| {
            let value = MirrorShow(m).cue_property(cue_id(n), field);
            value.and_then(|v| v.as_f64()).unwrap()
        };
        let at = |elapsed, remaining| ServerMessage::Progress {
            items: vec![ProgressItem {
                cue: cue_id(1),
                elapsed,
                remaining,
                position: None,
            }],
            waits: vec![WaitProgress {
                cue: cue_id(2),
                wait: WireWait::PostWait,
                elapsed: 3.0,
                remaining: 1.0,
            }],
            patches: Vec::new(),
        };
        progress.note(DocId(3), &at(1.0, Some(3.0)));
        // Of a cue that does not run (as far as the copy knows).
        assert_eq!(read(&m, 1, CueField::ActionElapsed), 0.0);
        let starts = [
            state(1, WireCueState::Running),
            state(2, WireCueState::PostWaiting),
        ];
        m.runtime(1, &starts);
        assert_eq!(read(&m, 1, CueField::ActionElapsed), 1.0);
        assert_eq!(read(&m, 1, CueField::PercentActionElapsed), 0.25);
        assert_eq!(read(&m, 1, CueField::PreWaitElapsed), 0.0);
        assert_eq!(read(&m, 2, CueField::PostWaitElapsed), 3.0);
        assert_eq!(read(&m, 2, CueField::PercentPostWaitElapsed), 0.75);
        // With no end known, or none at all, there is no share.
        progress.note(DocId(3), &at(9.0, None));
        assert_eq!(read(&m, 1, CueField::ActionElapsed), 9.0);
        assert_eq!(read(&m, 1, CueField::PercentActionElapsed), 0.0);
        progress.note(DocId(3), &at(0.0, Some(0.0)));
        assert_eq!(read(&m, 1, CueField::PercentActionElapsed), 0.0);
        // It ends and starts again before the next progress.
        progress.note(DocId(3), &at(9.0, None));
        let changes = vec![
            state(1, WireCueState::Idle),
            state(1, WireCueState::Running),
        ];
        progress.note(DocId(3), &ServerMessage::Runtime { seq: 2, changes });
        assert_eq!(read(&m, 1, CueField::ActionElapsed), 0.0);
        assert_eq!(read(&m, 2, CueField::PostWaitElapsed), 3.0);
        progress.note(DocId(3), &ServerMessage::Closed { doc: DocId(3) });
        assert_eq!(read(&m, 2, CueField::PostWaitElapsed), 0.0);
    }

    /// A playlist child's post-wait is the shown time to the next one, counted by its own action
    /// until then and not once it falls; told nothing any more, the cue reads its own again.
    #[test]
    fn a_shown_post_wait_counts_to_the_join_and_goes_with_it() {
        let mut m = mirror(1);
        let progress = Arc::new(LatestProgress::default());
        m.follow(Followed {
            doc: DocId(3),
            progress: progress.clone(),
            overrides_off: Arc::default(),
            go_windows: Arc::default(),
            playlist_currents: Arc::default(),
        });
        let read = |m: &Mirror, field| {
            let value = MirrorShow(m).cue_property(cue_id(1), field);
            value.and_then(|v| v.as_f64()).unwrap()
        };
        let shown = |post_wait| {
            RuntimeChange::ShownTimes(openlab_core::protocol::CueShownTimes {
                cue: cue_id(1),
                length: None,
                post_wait,
            })
        };
        let at = |elapsed| ServerMessage::Progress {
            items: vec![ProgressItem {
                cue: cue_id(1),
                elapsed,
                remaining: None,
                position: None,
            }],
            waits: Vec::new(),
            patches: Vec::new(),
        };
        m.runtime(1, &[state(1, WireCueState::Running), shown(Some(4.0))]);
        progress.note(DocId(3), &at(1.0));
        assert_eq!(read(&m, CueField::PostWait), 4.0);
        assert_eq!(read(&m, CueField::PostWaitElapsed), 1.0);
        assert_eq!(read(&m, CueField::PercentPostWaitElapsed), 0.25);
        progress.note(DocId(3), &at(4.0));
        assert_eq!(read(&m, CueField::PostWaitElapsed), 0.0);
        progress.note(DocId(3), &at(1.0));
        let falling = RuntimeChange::CueState {
            cue: cue_id(1),
            state: WireCueState::Running,
            reason: None,
            tailing: false,
            crossfade: Some(openlab_core::protocol::WireCrossfade::Out),
        };
        m.runtime(2, &[falling]);
        assert_eq!(read(&m, CueField::PostWaitElapsed), 0.0);
        m.runtime(3, &[shown(None)]);
        assert_eq!(read(&m, CueField::PostWait), 0.0);
    }

    fn text_of(text: &str) -> CueKind {
        CueKind::Text {
            stage: None,
            geometry: Default::default(),
            style: Box::new(openlab_core::TextStyle {
                text: text.into(),
                ..Default::default()
            }),
            picture: Default::default(),
        }
    }

    fn video_of(media: Option<&str>) -> CueKind {
        CueKind::Video {
            picture: Default::default(),
            media: media.map(openlab_core::MediaRef::new),
            stage: None,
            duration: None,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
        }
    }

    /// Everything of every cue of a big show is asked for: the answer stops at its limits.
    #[test]
    fn every_value_of_ten_thousand_cues_is_cut_short() {
        let m = mirror(10_000);
        let keys: Vec<String> = (crate::osc::CUE_VERBS.iter())
            .map(|verb| verb.name().to_string())
            .collect();
        let keys = rosc::OscType::String(json!(keys).to_string());
        let parsed = crate::osc::parse_address("/cue/*/valuesForKeys").unwrap();
        let mut budget = crate::osc::MATCH_BUDGET;
        let answer = crate::osc::resolve(&MirrorShow(&m), &parsed, &[keys], &mut budget);
        let values = |r: &crate::osc::Reply| {
            let data = r.data.as_ref().and_then(Value::as_object);
            data.map_or(0, serde_json::Map::len)
        };
        let each = values(&answer.replies[0]);
        let total: usize = answer.replies.iter().map(values).sum();
        assert!(answer.capped && each > 20);
        assert!(total <= crate::osc::MAX_VALUES + each, "{total}");
    }

    #[test]
    fn a_hostile_nesting_depth_is_cut_off_not_recursed() {
        let mut m = mirror(0);
        let mut deepest = cue(1000);
        for n in (1..1000).rev() {
            deepest = group(n, vec![deepest]);
        }
        m.workspace.cue_lists[0].cues = vec![deepest];
        let show = MirrorShow(&m);
        let object = show.cue_object(cue_id(1), Form::Whole).unwrap();
        let mut depth = 0;
        let mut at = &object;
        while let Some(child) = at["cues"].get(0) {
            depth += 1;
            at = child;
        }
        assert_eq!(depth, MAX_OBJECT_DEPTH);
        // Walks, lookups and locations are iterative.
        assert_eq!(show.cue_by_number("1000"), Some(cue_id(1000)));
        assert_eq!(
            locate(&m.workspace, cue_id(1000)).unwrap().groups.len(),
            999
        );
    }

    #[test]
    fn locate_gives_the_list_the_groups_and_the_index() {
        let mut m = mirror(2);
        m.workspace.cue_lists[0].cues = vec![cue(1), group(10, vec![cue(11), cue(12)])];
        assert_eq!(
            locate(&m.workspace, cue_id(12)),
            Some(Location {
                list: list_id(),
                groups: vec![cue_id(10)],
                index: 1
            })
        );
        assert_eq!(
            locate(&m.workspace, cue_id(10)),
            Some(Location {
                list: list_id(),
                groups: vec![],
                index: 1
            })
        );
        assert_eq!(locate(&m.workspace, cue_id(99)), None);
    }

    /// `/auditionMonitors` reads true only with the window of every stage open, as the engine last
    /// said; listeners are told when that changes, and a new copy of the show keeps it.
    #[test]
    fn the_audition_windows_are_open_when_every_stages_is() {
        let mut m = mirror(1);
        m.workspace.stages = [1, 2]
            .map(|n| openlab_core::Stage::new(StageId(Uuid::from_u128(n)), "S", 640, 360))
            .to_vec();
        let said = |open: [bool; 2]| -> Vec<StageEntry> {
            (m.workspace.stages.iter().zip(open))
                .map(|(s, audition_window)| {
                    let entry = json!({"stage": s.id, "audition_window": audition_window});
                    serde_json::from_value(entry).unwrap()
                })
                .collect()
        };
        let (none, one, both) = (
            said([false, false]),
            said([true, false]),
            said([true, true]),
        );
        let told = Applied::Updates(vec![Update::AuditionMonitors]);
        let quiet = || Applied::Updates(vec![]);
        assert_eq!(MirrorShow(&m).audition_windows(), None);
        assert_eq!(m.video_outputs(Some(true), &one), quiet());
        assert_eq!(MirrorShow(&m).audition_windows(), Some(false));
        assert_eq!(m.video_outputs(Some(true), &both), told);
        assert_eq!(m.video_outputs(Some(true), &both), quiet());
        let mut new = mirror(1);
        new.workspace.stages.clone_from(&m.workspace.stages);
        new.inherit(&m);
        assert_eq!(MirrorShow(&new).audition_windows(), Some(true));
        assert_eq!(m.video_outputs(Some(true), &none), told);
        // No video output: there are none to open.
        assert_eq!(m.video_outputs(Some(false), &none), quiet());
        assert_eq!(MirrorShow(&m).audition_windows(), None);
    }

    /// Duration is read for every cue but Audio and written only for Wait and Fade
    /// cues; a Wait cue's post-wait reads as its duration.
    #[test]
    fn durations_are_read_and_written_by_kind() {
        let mut m = mirror(4);
        let cues = &mut m.workspace.cue_lists[0].cues;
        cues[0].kind = CueKind::Wait { duration: 2.5 };
        cues[0].post_wait = 9.0;
        cues[1].kind = CueKind::Load {
            target: Some(cue_id(1)),
            load_to_time: -3.0,
        };
        cues[1].post_wait = 1.5;
        cues[2].kind = CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![],
        };
        let show = MirrorShow(&m);
        let read = |n, field| show.cue_property(cue_id(n), field);
        assert_eq!(read(1, CueField::Duration), Some(json!(2.5)));
        assert_eq!(read(1, CueField::PostWait), Some(json!(2.5)));
        assert_eq!(read(2, CueField::Duration), Some(json!(0.0)));
        assert_eq!(read(2, CueField::PostWait), Some(json!(1.5)));
        // A group's is what the engine says it shows: nothing told yet reads 0.
        assert_eq!(read(3, CueField::Duration), Some(json!(0.0)));
        assert_eq!(read(4, CueField::Duration), Some(json!(0.0)));
        let write = |n, field| show.writable(cue_id(n), field);
        assert!(write(1, CueField::Duration));
        assert!(write(1, CueField::PostWait));
        assert!(!write(2, CueField::Duration));
        assert!(!write(3, CueField::Duration));
        assert!(write(4, CueField::Name));
        assert!(!write(99, CueField::Name));
    }

    /// A Network cue's duration is how long it resends or fades its message (0: it sends once),
    /// and it is written like a Wait cue's.
    #[test]
    fn a_network_cues_duration_is_its_send_time_and_is_written() {
        let mut m = mirror(1);
        let send = openlab_core::NetworkSend {
            duration: 4.5,
            ..Default::default()
        };
        m.workspace.cue_lists[0].cues[0].kind = CueKind::Network {
            destination: openlab_core::NetworkPatchId(uuid::Uuid::nil()),
            address: "/x".into(),
            args: vec![],
            send: Box::new(send),
        };
        let show = MirrorShow(&m);
        assert_eq!(
            show.cue_property(cue_id(1), CueField::Duration),
            Some(json!(4.5))
        );
        assert!(show.writable(cue_id(1), CueField::Duration));
        // On a patch that sends text or hex it has no duration and no fade to read or write.
        let destination = openlab_core::NetworkPatchId(uuid::Uuid::from_u128(7));
        m.workspace
            .network_patches
            .push(openlab_core::NetworkPatch {
                id: destination,
                name: "Projector".into(),
                host: "127.0.0.1".into(),
                port: 4352,
                protocol: openlab_core::NetworkProtocol::Tcp,
                interface: None,
                message: openlab_core::NetworkMessageType::Text,
            });
        if let CueKind::Network { destination: d, .. } = &mut m.workspace.cue_lists[0].cues[0].kind
        {
            *d = destination;
        }
        let show = MirrorShow(&m);
        for field in [
            CueField::Duration,
            CueField::FadeType,
            CueField::FadeFrom,
            CueField::FadeTo,
            CueField::FadeNumberType,
            CueField::Fps,
            CueField::PathSmooth,
        ] {
            assert_eq!(show.cue_property(cue_id(1), field), None, "{field:?}");
            assert!(!show.writable(cue_id(1), field), "{field:?}");
        }
    }

    /// An Audio cue's duration is its action length from the media durations (snapshot, then
    /// runtime changes), as QLab answers a file's length; unknown is an error. Never writable.
    #[test]
    fn an_audio_cues_duration_follows_its_media_durations() {
        let no_fade = openlab_core::FadeSpec {
            duration: 0.0,
            curve: openlab_core::FadeCurve::Linear,
        };
        let audio = CueKind::Audio {
            fade_shape: None,
            media: Some(openlab_core::MediaRef::new("a.wav")),
            patch: openlab_core::PatchId(Uuid::from_u128(901)),
            start_time: 0.0,
            end_time: None,
            fade_in: no_fade,
            fade_out: no_fade,
            slices: vec![],
            last_slice_play_count: 1.into(),
            levels: Box::new(openlab_core::CueLevels {
                master_db: 0.0,
                outputs: vec![],
                crosspoints: vec![],
                gangs: vec![],
                input_db: vec![],
                trim_db: 0.0,
                output_trim_db: vec![],
            }),
            preload: false,
            rate: 1.0,
            preserve_pitch: false,
            effects: Default::default(),
        };
        let base = mirror(2);
        let mut workspace = base.workspace.clone();
        for c in &mut workspace.cue_lists[0].cues {
            c.kind = audio.clone();
        }
        let media = |n, duration| openlab_core::protocol::CueMediaDuration {
            audio_file: None,
            cue: cue_id(n),
            file: duration,
            trimmed: duration,
            duration,
            channels: None,
            picture: None,
            audio_tracks: Vec::new(),
            audio_track: None,
        };
        let mut m = Mirror::from_snapshot(Snapshot {
            revision: 0,
            runtime_seq: 0,
            document: base.document.clone(),
            workspace,
            cue_states: vec![],
            problems: vec![],
            group_warnings: vec![],
            playheads: vec![],
            active_list: None,
            previewing: vec![],
            previews_fading: Vec::new(),
            played: vec![],
            playlist_next: vec![],
            warnings: vec![],
            media_durations: vec![media(1, Some(4.25)).into()],
            shown_times: Vec::new(),
            auditioning: Vec::new(),
        });
        let read = |m: &Mirror, n| MirrorShow(m).cue_property(cue_id(n), CueField::Duration);
        assert_eq!(read(&m, 1), Some(json!(4.25)));
        assert_eq!(read(&m, 2), None, "not probed yet");
        assert!(!MirrorShow(&m).writable(cue_id(1), CueField::Duration));
        m.runtime(
            1,
            &[
                RuntimeChange::MediaDuration(media(2, Some(1.5))),
                RuntimeChange::MediaDuration(media(1, None)),
            ],
        );
        assert_eq!(read(&m, 1), None, "the file went missing");
        assert_eq!(read(&m, 2), Some(json!(1.5)));
    }

    /// A Video cue's duration is its movie's length, or its still's typed duration, from the
    /// media durations; unknown, or a still shown until stopped, is an error. Never writable.
    #[test]
    fn a_video_cues_duration_follows_its_media_durations() {
        let video = CueKind::Video {
            picture: Default::default(),
            media: Some(openlab_core::MediaRef::new("a.mov")),
            stage: None,
            duration: None,
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
        };
        let base = mirror(2);
        let mut workspace = base.workspace.clone();
        for c in &mut workspace.cue_lists[0].cues {
            c.kind = video.clone();
        }
        let media = |n, file, duration| openlab_core::protocol::CueMediaDuration {
            audio_file: None,
            cue: cue_id(n),
            file,
            trimmed: None,
            duration,
            channels: None,
            picture: None,
            audio_tracks: Vec::new(),
            audio_track: None,
        };
        let mut m = Mirror::from_snapshot(Snapshot {
            revision: 0,
            runtime_seq: 0,
            document: base.document.clone(),
            workspace,
            cue_states: vec![],
            problems: vec![],
            group_warnings: vec![],
            playheads: vec![],
            active_list: None,
            previewing: vec![],
            previews_fading: Vec::new(),
            played: vec![],
            playlist_next: vec![],
            warnings: vec![],
            // A movie of 2 s; a still shown until stopped.
            media_durations: vec![
                media(1, Some(2.0), Some(2.0)).into(),
                media(2, None, None).into(),
            ],
            shown_times: Vec::new(),
            auditioning: Vec::new(),
        });
        let read = |m: &Mirror, n| MirrorShow(m).cue_property(cue_id(n), CueField::Duration);
        assert_eq!(read(&m, 1), Some(json!(2.0)));
        assert_eq!(
            read(&m, 2),
            None,
            "a still shown until stopped has no length"
        );
        assert!(!MirrorShow(&m).writable(cue_id(1), CueField::Duration));
        // The still is given a duration.
        m.runtime(
            1,
            &[RuntimeChange::MediaDuration(media(2, None, Some(5.0)))],
        );
        assert_eq!(read(&m, 2), Some(json!(5.0)));
    }
}
