// SPDX-License-Identifier: GPL-3.0-or-later

//! One workspace as its snapshot and the engine's changes build it (docs/protocol.md section 4).
//! No UI, sockets or clock. The UI only reads it: every edit goes to the engine and comes back
//! here as a change.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::lists::GoList;
use openlab_core::protocol::{
    CollaborationState, CueMediaDuration, CueMeter, CueShownTimes, Delete, DocumentState, LogEntry,
    MAX_STANDBY_LISTS, MediaCopyReport, Mover, OutputMeter, PatchLiveLevel, PersonSelection,
    ProgressItem, RemoteShowState, RouteEntry, RuntimeChange, ServerMessage, Snapshot, StageEntry,
    Standby, StandbyHead, SystemStatus, TimecodeInputState, TimecodeInputStatus, TransportAction,
    Upsert, WaitProgress, WireBrokenReason, WireCrossfade, WireCueState, WireGoIgnored,
    WireProblem, WireWait, WireWarning,
};
use openlab_core::{
    Cue, CueContainer, CueId, CueIndex, CueKind, CueList, CueListId, EffectCatalogue, PatchId,
    Target, VoiceMessage, Workspace,
};

/// Warnings kept for the window; older ones are in the show log.
const MAX_RUNTIME_WARNINGS: usize = 100;
/// Live show-log entries kept; a log window reads further back with `log_tail`.
const MAX_LOG_ENTRIES: usize = 1000;

/// A count every workspace's store shares, so the stream that began running last can be found
/// among all of them (the Timecode Status window's monitor).
static TIMECODE_RUN_ORDER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The next place in the order streams began in.
pub fn next_timecode_order() -> u64 {
    TIMECODE_RUN_ORDER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// What came of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Yes,
    /// Old news, or a message that is not the store's.
    Ignored,
    /// A change was missed, or does not fit: the whole state has to be asked for again.
    Gap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunState {
    pub state: WireCueState,
    pub reason: Option<WireBrokenReason>,
}

/// A cue's two countdowns.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Waits {
    pub pre: Option<WaitProgress>,
    pub post: Option<WaitProgress>,
}

/// The last meter message, and how many have come (a view lets old peaks fall on its own clock).
#[derive(Clone, Debug, Default)]
pub struct Meters {
    pub outputs: Vec<OutputMeter>,
    pub cues: Vec<CueMeter>,
    pub count: u64,
}

/// The cues whose files are being copied into the show folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copying {
    pub cues: HashSet<CueId>,
    pub on_demand: bool,
}

/// How long after it was drawn a moved playhead counts as not seen, seconds: a hand on its way
/// down to GO still comes down.
const HEAD_SEEN_AFTER: f64 = 0.3;

/// Somebody else on the show who has a cue selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Other {
    /// Which colour stands for them on every computer.
    pub colour: u8,
    pub name: String,
}

#[derive(Clone, Copy, Debug)]
struct UnseenHead {
    /// What stood by before it, and since which change.
    from: (Option<CueId>, u64),
    /// Once it was drawn where it is now: seen from then.
    until: Option<f64>,
}

/// Something the operator fired, as it was counted here when it was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    /// Its number in the [`GoList`].
    Transport(u64),
    /// A cue hotkey, by its number among those.
    Hotkey(u64),
}

/// A request of this app's that may move the playhead of `list` and is not known to be carried out.
#[derive(Clone, Copy, Debug)]
struct HeadAsked {
    press: Press,
    list: CueListId,
    leaves: Leaves,
    /// The runtime message that holds what it did.
    answered: Option<u64>,
    /// The operator asked for a step from there, and nobody could say to where: what they press now
    /// is for a cue nobody knows.
    lost: bool,
}

/// Where a request of this app's leaves the playhead of a list, as far as is known here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leaves {
    Known(Option<CueId>),
    Unknown,
}

#[derive(Debug)]
pub struct Store {
    workspace: Workspace,
    index: CueIndex,
    /// Rises with every change of which cues there are or where.
    structure: u64,
    /// Rises with every change of the model.
    edits: u64,
    revision: u64,
    runtime_seq: u64,
    pub document: DocumentState,
    /// Always audition as the window shows it and GO sends it: the operator's switch at once, else
    /// the engine's word in `document`.
    always_audition: bool,
    /// Switches of it not answered yet: until then an earlier `document` does not move it.
    always_audition_unanswered: usize,
    states: HashMap<CueId, RunState>,
    /// The cues that have ended and still sound: their effects ring on. None of them runs.
    tailing: HashSet<CueId>,
    /// The cues falling in their playlist's crossfade; told with a cue's state, whose next one ends it.
    crossfading_out: HashSet<CueId>,
    /// Where a cue stood when it last ended, until it starts again. The engine says that its
    /// effects ring on a moment after it says that it ended.
    tail_stands: HashMap<CueId, ProgressItem>,
    /// The audio effects this engine has; `None` from one without any.
    pub effects: Option<EffectCatalogue>,
    /// The runtime message each active cue started in: how the Active Cues list is ordered. A
    /// snapshot does not say when its cues started, so they have none and come first.
    started: HashMap<CueId, u64>,
    problems: HashMap<CueId, Vec<WireProblem>>,
    /// Grows as a cue's problems come, go or change.
    pub problems_changed: u64,
    group_warnings: HashSet<CueId>,
    playheads: HashMap<CueListId, (Option<CueId>, u64)>,
    /// Which list this app's GO fires.
    pub go_list: GoList,
    pub previewing: HashSet<CueId>,
    /// Those of `previewing` a panic is fading out: still heard, and can be previewed afresh.
    pub previews_fading: HashSet<CueId>,
    /// The cues running or previewing on the audition outputs; their state comes as any cue's.
    pub auditioning: HashSet<CueId>,
    pub played: HashSet<CueId>,
    pub playlist_next: HashMap<CueId, CueId>,
    pub progress: HashMap<CueId, ProgressItem>,
    /// The rate each reporting cue plays its file at, read from its progress.
    gauges: HashMap<CueId, RateGauge>,
    pub waits: HashMap<CueId, Waits>,
    pub patch_levels: HashMap<PatchId, Vec<PatchLiveLevel>>,
    pub durations: HashMap<CueId, CueMediaDuration>,
    /// What the list shows for each group and each playlist's child, worked out by the engine.
    shown_times: HashMap<CueId, CueShownTimes>,
    /// Counts the changes to `durations` and `shown_times`.
    pub durations_changed: u64,
    /// For the Video cues whose file changed, or what the engine says of it: when, as
    /// [`Self::file_news`] counts.
    files_changed: HashMap<CueId, u64>,
    /// When all of them did, with a new whole state.
    files_from: u64,
    file_changes: u64,
    /// Workspace notices in force.
    pub warnings: Vec<WireWarning>,
    /// What went wrong while running, oldest first.
    pub runtime_warnings: VecDeque<WireWarning>,
    pub go_protected: bool,
    /// How many GOs the double-GO protection has refused: the GO button flashes on each.
    pub go_blocked: u64,
    pub status: Option<SystemStatus>,
    /// How many statuses have come, to tell one from the one before it.
    pub statuses: u64,
    pub log: VecDeque<(u64, LogEntry)>,
    /// The number of the engine's newest log record known of.
    log_seq: u64,
    /// Records were missed: a log window reads `log_tail` again.
    pub log_gap: bool,
    /// The connections made so far: each may be a new engine run, whose records count from 1.
    pub log_run: u64,
    pub meters: Meters,
    pub copying: Copying,
    /// The end of a copy, for the window to take and tell.
    pub copied: Option<MediaCopyReport>,
    /// Copies that have ended, so each window tells of a new one once.
    pub copies_ended: u64,
    /// The address a `set_osc_capture` wait took, for the settings page to take.
    pub osc_captured: Option<String>,
    /// The MIDI devices this machine lists, as the engine last said (`None` until it has).
    pub midi_devices: Option<MidiDevices>,
    /// The audio input devices this machine lists and the microphone access, as the engine last
    /// said (`None` until it has).
    pub input_devices: Option<InputDevices>,
    /// The voice message a `set_midi_capture` wait took, for the window to take.
    pub midi_captured: Option<VoiceMessage>,
    pub routes: Vec<RouteEntry>,
    pub stages: Vec<StageEntry>,
    /// The displays the stage host lists, and whether this machine plays video at all (`None`:
    /// not said), as the engine's last `video_outputs` said.
    pub displays: Vec<openlab_core::stage_link::Display>,
    pub video: Option<bool>,
    /// What each cue list following timecode reads, as the engine last said (`timecode_input`);
    /// a list that stopped following has no entry. A snapshot does not carry it: kept across one
    /// for the lists still there, as the engine sends a list's status only when it changes.
    pub timecode_inputs: HashMap<CueListId, TimecodeInputStatus>,
    /// When each list in `timecode_inputs` last began to run on its code, in the order shared by
    /// every store, so the monitor can show the stream that started last.
    pub timecode_run_since: HashMap<CueListId, u64>,
    /// The name of the computer whose show this is, for one joined over the network; `None`: ours.
    pub host: Option<String>,
    /// What the show computer allows here and how the link to it is, once it has said.
    pub remote: Option<RemoteShowState>,
    /// Who may join this show from another computer (a show of ours), once the engine has said.
    pub collaboration: Option<CollaborationState>,
    /// What the others on the show have selected, by cue: each person's colour and name, the show
    /// computer first.
    pub others_at: HashMap<CueId, Vec<Other>>,
    /// Playheads another computer moved and the operator may not have seen move.
    unseen_heads: HashMap<CueListId, Vec<UnseenHead>>,
    /// What this app sent about a playhead and is not known to be carried out.
    heads_asked: Vec<HeadAsked>,
    /// What this app sent, from the first that is not known to be carried out, with its answer's
    /// message (0: none, it was refused).
    presses: VecDeque<(Press, Option<u64>)>,
    /// Counts what the engine said of that: a join code's time counts from the saying.
    pub collaboration_said: u64,
}

/// The MIDI input and output devices by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiDevices {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// The audio input devices and whether openLab may read them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputDevices {
    pub devices: Vec<openlab_core::InputDeviceEntry>,
    pub access: openlab_core::MicrophoneAccess,
}

/// Whether the cue has a run the engine reports progress for.
pub fn is_running(state: WireCueState) -> bool {
    matches!(
        state,
        WireCueState::Running
            | WireCueState::Fading
            | WireCueState::Paused
            | WireCueState::Stopping
    )
}

/// Whether the cue is doing anything: a run or one of its waits.
pub fn is_active(state: WireCueState) -> bool {
    is_running(state) || matches!(state, WireCueState::PreWaiting | WireCueState::PostWaiting)
}

impl Store {
    pub fn new(snapshot: Snapshot) -> Self {
        let index = CueIndex::build(&snapshot.workspace);
        let mut store = Self {
            go_list: GoList::first(&snapshot.workspace, snapshot.active_list),
            index,
            workspace: snapshot.workspace,
            structure: 0,
            edits: 0,
            revision: snapshot.revision,
            runtime_seq: snapshot.runtime_seq,
            always_audition: snapshot.document.always_audition,
            always_audition_unanswered: 0,
            document: snapshot.document,
            states: HashMap::new(),
            tailing: HashSet::new(),
            crossfading_out: HashSet::new(),
            tail_stands: HashMap::new(),
            effects: None,
            started: HashMap::new(),
            problems: HashMap::new(),
            problems_changed: 0,
            group_warnings: HashSet::new(),
            playheads: HashMap::new(),
            previewing: HashSet::new(),
            previews_fading: HashSet::new(),
            auditioning: HashSet::new(),
            played: HashSet::new(),
            playlist_next: HashMap::new(),
            progress: HashMap::new(),
            gauges: HashMap::new(),
            waits: HashMap::new(),
            patch_levels: HashMap::new(),
            durations: HashMap::new(),
            shown_times: HashMap::new(),
            durations_changed: 0,
            files_changed: HashMap::new(),
            files_from: 0,
            file_changes: 0,
            warnings: snapshot.warnings,
            runtime_warnings: VecDeque::new(),
            go_protected: false,
            go_blocked: 0,
            status: None,
            statuses: 0,
            log: VecDeque::new(),
            log_seq: 0,
            log_gap: false,
            log_run: 0,
            meters: Meters::default(),
            copying: Copying::default(),
            copied: None,
            copies_ended: 0,
            osc_captured: None,
            midi_devices: None,
            input_devices: None,
            midi_captured: None,
            routes: Vec::new(),
            stages: Vec::new(),
            displays: Vec::new(),
            video: None,
            timecode_inputs: HashMap::new(),
            timecode_run_since: HashMap::new(),
            host: None,
            remote: None,
            collaboration: None,
            others_at: HashMap::new(),
            unseen_heads: HashMap::new(),
            heads_asked: Vec::new(),
            presses: VecDeque::new(),
            collaboration_said: 0,
        };
        store.tailing = snapshot
            .cue_states
            .iter()
            .filter(|e| e.tailing)
            .map(|e| e.cue)
            .collect();
        store.crossfading_out = snapshot
            .cue_states
            .iter()
            .filter(|e| e.crossfade == Some(WireCrossfade::Out))
            .map(|e| e.cue)
            .collect();
        store.states = snapshot
            .cue_states
            .into_iter()
            .map(|e| {
                let (state, reason) = (e.state, e.reason);
                (e.cue, RunState { state, reason })
            })
            .collect();
        store.problems = snapshot
            .problems
            .into_iter()
            .map(|p| (p.cue, p.problems))
            .collect();
        store.group_warnings = snapshot.group_warnings.into_iter().collect();
        store.playheads = snapshot
            .playheads
            .into_iter()
            .map(|p| (p.list, (p.cue, p.rev)))
            .collect();
        store.previewing = snapshot.previewing.into_iter().collect();
        store.previews_fading = snapshot.previews_fading.into_iter().collect();
        store.auditioning = snapshot.auditioning.into_iter().collect();
        store.played = snapshot.played.into_iter().collect();
        store.playlist_next = snapshot
            .playlist_next
            .into_iter()
            .map(|e| (e.group, e.cue))
            .collect();
        store.durations = snapshot
            .media_durations
            .into_iter()
            .map(|d| (d.cue, Arc::unwrap_or_clone(d)))
            .collect();
        store.shown_times = snapshot
            .shown_times
            .into_iter()
            .map(|t| (t.cue, t))
            .collect();
        store
    }

    /// Takes a new whole state; what a snapshot does not carry and is still true stays.
    fn replace(&mut self, snapshot: Snapshot) {
        let mut new = Self::new(snapshot);
        new.structure = self.structure + 1;
        if self.always_audition_unanswered > 0 {
            new.always_audition = self.always_audition;
            new.always_audition_unanswered = self.always_audition_unanswered;
        }
        let before = std::mem::take(&mut self.go_list);
        // One answered is in the snapshot.
        let mut asked = std::mem::take(&mut self.heads_asked);
        asked.retain(|a| a.answered.is_none());
        new.heads_asked = asked;
        new.presses = std::mem::take(&mut self.presses);
        for (_, answered) in &mut new.presses {
            *answered = answered.map(|_| 0);
        }
        new.settle_heads();
        new.go_list.take_snapshot(before, &new.workspace);
        new.effects = self.effects.take();
        new.tail_stands = std::mem::take(&mut self.tail_stands);
        new.edits = self.edits + 1;
        new.durations_changed = self.durations_changed + 1;
        new.file_changes = self.file_changes + 1;
        new.files_from = new.file_changes;
        new.go_blocked = self.go_blocked;
        new.status = self.status.take();
        new.statuses = self.statuses;
        new.log = std::mem::take(&mut self.log);
        new.log_seq = self.log_seq;
        new.log_gap = self.log_gap;
        new.log_run = self.log_run;
        new.meters.count = self.meters.count + 1;
        new.copying = std::mem::take(&mut self.copying);
        new.copied = self.copied.take();
        new.copies_ended = self.copies_ended;
        new.problems_changed = self.problems_changed + 1;
        new.osc_captured = self.osc_captured.take();
        new.midi_devices = self.midi_devices.take();
        new.input_devices = self.input_devices.take();
        new.midi_captured = self.midi_captured.take();
        new.routes = std::mem::take(&mut self.routes);
        new.stages = std::mem::take(&mut self.stages);
        // The engine says again what each list it follows reads after every snapshot; a list it no
        // longer follows (gone, or its sync turned off while this connection was away) is told no
        // more, so its status goes here.
        let lists: HashSet<CueListId> = (new.workspace.cue_lists.iter())
            .filter(|l| l.timecode.follows())
            .map(|l| l.id)
            .collect();
        new.timecode_inputs = std::mem::take(&mut self.timecode_inputs);
        new.timecode_inputs.retain(|l, _| lists.contains(l));
        new.timecode_run_since = std::mem::take(&mut self.timecode_run_since);
        new.timecode_run_since.retain(|l, _| lists.contains(l));
        new.host = self.host.take();
        new.remote = self.remote.take();
        new.collaboration = self.collaboration.take();
        new.collaboration_said = self.collaboration_said;
        *self = new;
    }

    /// Always audition was switched, and the engine is being told.
    pub fn switch_always_audition(&mut self, on: bool) {
        self.always_audition = on;
        self.always_audition_unanswered += 1;
    }

    /// The engine answered a switch of always audition: with none left to answer, one it did not
    /// take goes back to what the engine holds.
    pub fn always_audition_answered(&mut self, taken: bool) {
        self.always_audition_unanswered = self.always_audition_unanswered.saturating_sub(1);
        if !taken && self.always_audition_unanswered == 0 {
            self.always_audition = self.document.always_audition;
        }
    }

    // Reading

    pub fn always_audition(&self) -> bool {
        self.always_audition
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn index(&self) -> &CueIndex {
        &self.index
    }

    pub fn structure(&self) -> u64 {
        self.structure
    }

    pub fn edits(&self) -> u64 {
        self.edits
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn runtime_seq(&self) -> u64 {
        self.runtime_seq
    }

    pub fn cue(&self, id: CueId) -> Option<&Cue> {
        self.index.locate(&self.workspace, id)
    }

    /// What a cue's target `id` names: a cue, else a cue list or cart.
    pub fn target(&self, id: CueId) -> Option<Target<'_>> {
        let list = || self.list(CueListId(id.0)).map(Target::List);
        self.cue(id).map(Target::Cue).or_else(list)
    }

    pub fn list(&self, id: CueListId) -> Option<&CueList> {
        self.workspace.cue_lists.iter().find(|l| l.id == id)
    }

    pub fn playhead(&self, list: CueListId) -> Option<CueId> {
        self.head(list).0
    }

    /// Where the lists stand by now, for a new engine to open the workspace with. The active one first,
    /// so that a show with more lists than can be named keeps it. A list with no cues has not run past its
    /// last: it is left out, or it would stand by on nothing if the show opens with cues in it again (their
    /// removal was lost).
    pub fn standby(&self) -> Standby {
        let active = self.go_list.active();
        let mut lists: Vec<CueListId> = (self.workspace.cue_lists.iter())
            .filter(|l| !l.is_cart() && !l.cues.is_empty())
            .map(|l| l.id)
            .collect();
        lists.sort_by_key(|l| Some(*l) != active);
        lists.truncate(MAX_STANDBY_LISTS);
        Standby {
            playheads: (lists.into_iter())
                .map(|list| StandbyHead {
                    list,
                    cue: self.playhead(list),
                })
                .collect(),
            active_list: active,
            last_heard_ms: None,
        }
    }

    /// The operator went to `list` (picked it, or a cue in it, or came to its window): GO goes with
    /// them.
    pub fn go_to(&mut self, list: CueListId) {
        self.go_list.go_to(&self.workspace, list);
    }

    /// The list a GO from a view on `shown` fires, whose standing-by cue its GO area names: the list
    /// GO is on, but a cart's own (a cart has no playhead: its GO starts the selected tiles).
    pub fn go_from(&self, shown: CueListId) -> CueListId {
        let cart = self.list(shown).is_some_and(CueList::is_cart);
        self.go_list.now().filter(|_| !cart).unwrap_or(shown)
    }

    /// The name of the list GO fires when that is not `shown`, the one on screen.
    pub fn go_elsewhere(&self, shown: CueListId) -> Option<&str> {
        let list = self.go_from(shown);
        let elsewhere = self.list(list).filter(|_| list != shown);
        elsewhere.map(|l| l.name.as_str())
    }

    /// A cue's problems: what is wrong with it, found without running it.
    pub fn problems(&self, cue: CueId) -> &[WireProblem] {
        self.problems.get(&cue).map_or(&[], Vec::as_slice)
    }

    /// The cues with problems, in no order.
    pub fn broken(&self) -> impl Iterator<Item = (CueId, &[WireProblem])> {
        self.problems.iter().map(|(id, p)| (*id, p.as_slice()))
    }

    pub fn has_broken_child(&self, group: CueId) -> bool {
        self.group_warnings.contains(&group)
    }

    /// Whether something keeps `cue`, or a cue inside it, from playing. One marked broken only for a
    /// mistake that takes nothing from what it does ([`WireProblem::lets_play`]) plays.
    pub fn cannot_play(&self, cue: &Cue) -> bool {
        self.states
            .get(&cue.id)
            .is_some_and(|run| run.state == WireCueState::Broken && run.reason.is_some())
            || self.problems(cue.id).iter().any(|p| !p.lets_play())
            || cue.children().iter().any(|c| self.cannot_play(c))
    }

    /// The state a cue shows: its run's, else broken when it has problems.
    pub fn state(&self, cue: CueId) -> RunState {
        self.states.get(&cue).copied().unwrap_or(RunState {
            state: if self.problems.contains_key(&cue) {
                WireCueState::Broken
            } else {
                WireCueState::Idle
            },
            reason: None,
        })
    }

    /// Which active and previewed cues started before which: a cue with a lower number did.
    pub fn started(&self, cue: CueId) -> u64 {
        self.started.get(&cue).copied().unwrap_or_default()
    }

    /// The cues doing something, in no order.
    pub fn active(&self) -> impl Iterator<Item = (CueId, RunState)> {
        self.states
            .iter()
            .filter(|(_, run)| is_active(run.state))
            .map(|(id, run)| (*id, *run))
    }

    /// The cue has ended and its effects still sound. One started again meanwhile runs, and one
    /// that has become broken says so.
    pub fn is_ringing(&self, cue: CueId) -> bool {
        let run = self.state(cue);
        self.tailing.contains(&cue)
            && matches!(run.state, WireCueState::Idle | WireCueState::Loaded)
    }

    /// The cue plays on its way out of its playlist's crossfade. Paused or stopped there, it says
    /// that instead.
    pub fn is_crossfading_out(&self, cue: CueId) -> bool {
        self.crossfading_out.contains(&cue)
            && matches!(
                self.state(cue).state,
                WireCueState::Running | WireCueState::Fading | WireCueState::PostWaiting
            )
    }

    /// Whether the cue has been told to leave its playlist's crossfade, paused or not.
    pub fn is_marked_leaving(&self, cue: CueId) -> bool {
        self.crossfading_out.contains(&cue)
    }

    /// A group's length, as the list shows it: none for a group that has none, or for any
    /// other cue.
    pub fn shown_length(&self, cue: CueId) -> Option<f64> {
        self.shown_times.get(&cue)?.length
    }

    /// A playlist child's time from its start to the next one's, shown for its post-wait; none
    /// for a cue that shows its own.
    pub fn join(&self, cue: CueId) -> Option<f64> {
        self.shown_times.get(&cue)?.post_wait
    }

    /// The cue is being previewed: a press does not preview it again. One a panic is fading out can
    /// be.
    pub fn is_previewing(&self, cue: CueId) -> bool {
        self.previewing.contains(&cue) && !self.previews_fading.contains(&cue)
    }

    /// Whether any cue's effects sound on after it.
    pub fn any_tail(&self) -> bool {
        !self.tailing.is_empty()
    }

    /// Where a ringing cue stood when it ended. One that played to its end stands there: the
    /// last time heard of it came a moment before.
    pub fn tail_stand(&self, cue: CueId) -> Option<ProgressItem> {
        let stood = self.tail_stands.get(&cue)?;
        let mut stood = *stood;
        if let Some(left) = stood.remaining.filter(|left| *left < 0.15) {
            stood.elapsed += left;
            stood.remaining = Some(0.0);
        }
        Some(stood)
    }

    pub fn is_playing(&self) -> bool {
        self.active().next().is_some() || !self.previewing.is_empty()
    }

    // Applying

    pub fn apply(&mut self, message: ServerMessage) -> Applied {
        match message {
            ServerMessage::Welcome {
                snapshot, effects, ..
            } => {
                let Some(snapshot) = snapshot else {
                    return Applied::Ignored;
                };
                self.replace(*snapshot);
                self.effects = effects.map(|e| *e);
                // A new connection's health is not known yet, and the engine run may be another,
                // counting its records from 1: the old one's would stand after them.
                self.status = None;
                self.log.clear();
                self.log_run += 1;
                self.log_seq = 0;
                self.log_gap = true;
                self.copying = Copying::default();
                // The engine says again what each list follows, after the snapshot.
                self.timecode_inputs.clear();
                self.timecode_run_since.clear();
            }
            ServerMessage::Snapshot { snapshot } => self.replace(*snapshot),
            ServerMessage::ModelChanged {
                revision,
                upserts,
                deletes,
            } => return self.model_changed(revision, &upserts, &deletes),
            ServerMessage::Runtime { seq, changes } => return self.runtime(seq, changes),
            ServerMessage::Document { document } => {
                if self.always_audition_unanswered == 0 {
                    self.always_audition = document.always_audition;
                }
                self.document = document;
            }
            ServerMessage::Progress {
                items,
                waits,
                patches,
            } => self.progressed(items, waits, patches),
            ServerMessage::Meters { outputs, cues } => {
                self.meters = Meters {
                    outputs,
                    cues,
                    count: self.meters.count + 1,
                };
            }
            ServerMessage::Warnings { warnings } => self.warnings = warnings,
            ServerMessage::Status { status } => {
                // A push dropped for a slow client shows only here.
                self.log_gap |= status.log_seq > self.log_seq && self.log_seq > 0;
                self.status = Some(*status);
                self.statuses = self.statuses.wrapping_add(1);
            }
            ServerMessage::LogEntry { seq, entry } => {
                if seq <= self.log_seq {
                    return Applied::Ignored;
                }
                self.log_gap |= self.log_seq > 0 && seq - self.log_seq > 1;
                self.log_seq = seq;
                self.log.push_back((seq, entry));
                self.trim_log();
            }
            ServerMessage::VideoOutputs {
                displays,
                video,
                routes,
                stages,
            } => {
                self.routes = routes;
                self.stages = stages;
                self.displays = displays;
                self.video = video;
            }
            ServerMessage::MediaCopyProgress {
                cues, on_demand, ..
            } => {
                self.copying = Copying {
                    cues: cues.into_iter().collect(),
                    on_demand,
                };
            }
            ServerMessage::MediaCopied { report } => {
                self.copying = Copying::default();
                self.copied = Some(*report);
                self.copies_ended += 1;
            }
            ServerMessage::OscCaptured { address } => self.osc_captured = Some(address),
            ServerMessage::MidiCaptured { message } => self.midi_captured = Some(message),
            ServerMessage::MidiDevices { inputs, outputs } => {
                self.midi_devices = Some(MidiDevices { inputs, outputs });
            }
            ServerMessage::InputDevices { devices, access } => {
                self.input_devices = Some(InputDevices { devices, access });
            }
            // The client's own.
            ServerMessage::Log { .. }
            | ServerMessage::Workspaces { .. }
            | ServerMessage::Closed { .. }
            | ServerMessage::WaveformPartial { .. }
            | ServerMessage::JoinWaiting { .. }
            | ServerMessage::Result { .. }
            | ServerMessage::Error { .. } => return Applied::Ignored,
            ServerMessage::Selections { people } => self.set_others(people),
            ServerMessage::Collaboration { state } => self.set_collaboration(*state),
            ServerMessage::RemoteShow { state } => self.remote = Some(*state),
        }
        Applied::Yes
    }

    pub fn set_collaboration(&mut self, state: CollaborationState) {
        self.collaboration = Some(state);
        self.collaboration_said += 1;
    }

    /// The answer to a `log_tail`: it takes the place of the live entries.
    pub fn set_log(&mut self, entries: Vec<LogEntry>, seq: u64) {
        let first = seq.saturating_sub(u64::try_from(entries.len()).unwrap_or(0));
        let newer: Vec<_> = self.log.drain(..).filter(|(s, _)| *s > seq).collect();
        // Records missed while the answer was on its way are asked for again.
        let mut whole = seq;
        for (s, _) in &newer {
            if s - whole > 1 {
                break;
            }
            whole = *s;
        }
        let newest = self.status.as_ref().map_or(0, |s| s.log_seq);
        self.log = entries
            .into_iter()
            .enumerate()
            .map(|(i, e)| (first + u64::try_from(i).unwrap_or(0) + 1, e))
            .chain(newer)
            .collect();
        self.trim_log();
        self.log_seq = self.log_seq.max(seq);
        self.log_gap = whole < self.log_seq.max(newest);
    }

    fn trim_log(&mut self) {
        let over = self.log.len().saturating_sub(MAX_LOG_ENTRIES);
        self.log.drain(..over);
    }

    /// With the effects the engine said it has.
    pub fn with_effects(mut self, effects: Option<EffectCatalogue>) -> Self {
        self.effects = effects;
        self
    }

    /// The engine is gone: nothing plays any more.
    pub fn clear_runtime(&mut self) {
        self.others_at.clear();
        self.unseen_heads.clear();
        self.heads_asked.clear();
        self.presses.clear();
        self.tailing.clear();
        self.crossfading_out.clear();
        self.tail_stands.clear();
        self.states.retain(|_, run| !is_active(run.state));
        self.started.clear();
        self.previewing.clear();
        self.previews_fading.clear();
        self.auditioning.clear();
        self.progress.clear();
        self.gauges.clear();
        self.waits.clear();
        if !self.shown_times.is_empty() {
            self.shown_times.clear();
            self.durations_changed += 1;
        }
        self.patch_levels.clear();
        self.go_protected = false;
        self.copying = Copying::default();
        self.status = None;
        self.timecode_inputs.clear();
        self.timecode_run_since.clear();
        self.meters = Meters {
            count: self.meters.count + 1,
            ..Meters::default()
        };
    }

    fn set_others(&mut self, people: Vec<PersonSelection>) {
        self.others_at.clear();
        for person in people {
            let name = match person.name {
                Some(name) => name,
                None => match &self.host {
                    Some(host) => host.clone(),
                    // This computer's own.
                    None => continue,
                },
            };
            for cue in person.cues {
                self.others_at.entry(cue).or_default().push(Other {
                    colour: person.colour,
                    name: name.clone(),
                });
            }
        }
    }

    /// The playhead of `list` is about to go elsewhere, by whose action.
    fn head_moves(&mut self, list: CueListId, by: Option<Mover>) {
        if !matches!(by, Some(Mover::Person(_))) {
            self.unseen_heads.remove(&list);
            return;
        }
        let from = self.head(list);
        let moves = self.unseen_heads.entry(list).or_default();
        // Two moves with nothing drawn between them are one.
        if moves.last().is_none_or(|last| last.until.is_some()) {
            moves.push(UnseenHead { from, until: None });
        }
    }

    /// A transport action goes to the engine; the number [`Store::transport_answered`] names it by.
    pub(crate) fn transport_sent(&mut self, action: &TransportAction) -> u64 {
        let sent = self.go_list.sent();
        let first = |l: &CueList| Leaves::Known(l.cues.first().map(|c| c.id));
        let heads = match action {
            TransportAction::SetPlayhead { list, cue } => vec![(*list, Leaves::Known(*cue))],
            TransportAction::ResetAll => self.all_heads(first),
            action if crate::press::starts(action) => self.all_heads(|_| Leaves::Unknown),
            _ => Vec::new(),
        };
        self.heads_go(Press::Transport(sent), heads);
        sent
    }

    /// A cue hotkey goes to the engine as press `nr`.
    pub(crate) fn hotkey_sent(&mut self, nr: u64) {
        let heads = self.all_heads(|_| Leaves::Unknown);
        self.heads_go(Press::Hotkey(nr), heads);
    }

    /// Whatever starts may go to a cue of any list; which, only the engine knows.
    fn all_heads(&self, leaves: impl Fn(&CueList) -> Leaves) -> Vec<(CueListId, Leaves)> {
        let lists = self.workspace.cue_lists.iter().filter(|l| !l.is_cart());
        lists.map(|l| (l.id, leaves(l))).collect()
    }

    fn heads_go(&mut self, press: Press, heads: Vec<(CueListId, Leaves)>) {
        self.presses.push_back((press, None));
        for (list, leaves) in heads {
            self.heads_asked.push(HeadAsked {
                press,
                list,
                leaves,
                answered: None,
                lost: false,
            });
        }
    }

    /// The engine answered: `seq` names the runtime message that holds what the action did,
    /// `None`: it was refused or never got there.
    pub(crate) fn transport_answered(&mut self, sent: u64, seq: Option<u64>) {
        self.go_list.answered(sent, seq);
        self.head_answered(Press::Transport(sent), seq);
    }

    /// As [`Store::transport_answered`], of any press.
    pub(crate) fn head_answered(&mut self, press: Press, seq: Option<u64>) {
        match seq {
            Some(seq) => {
                for asked in self.heads_asked.iter_mut().filter(|a| a.press == press) {
                    asked.answered = Some(seq);
                }
            }
            None => self.heads_asked.retain(|a| a.press != press),
        }
        for (_, answered) in self.presses.iter_mut().filter(|(p, _)| *p == press) {
            *answered = Some(seq.unwrap_or(0));
        }
        self.settle_heads();
    }

    /// Lets go of what was carried out and is applied here.
    fn settle_heads(&mut self) {
        let applied = self.runtime_seq;
        let done =
            |(_, answered): &mut (_, Option<u64>)| answered.is_some_and(|seq| seq <= applied);
        while self.presses.pop_front_if(done).is_some() {}
        (self.heads_asked).retain(|asked| asked.answered.is_none_or(|seq| seq > applied));
    }

    /// The operator chose the cue `list` stands on, wherever another computer put the playhead.
    pub(crate) fn head_chosen(&mut self, list: CueListId) {
        self.unseen_heads.remove(&list);
    }

    /// The window was drawn at `now`: a moved playhead is seen a moment after.
    pub(crate) fn heads_drawn(&mut self, now: f64) {
        for head in self.unseen_heads.values_mut().flatten() {
            head.until.get_or_insert(now + HEAD_SEEN_AFTER);
        }
        self.unseen_heads.retain(|_, moves| {
            moves.retain(|head| head.until.is_none_or(|until| now < until));
            !moves.is_empty()
        });
    }

    /// The last request of this app's that may move the playhead of `list` and is not known to be
    /// carried out.
    fn last_asked(&self, list: CueListId) -> Option<&HeadAsked> {
        self.heads_asked.iter().rev().find(|a| a.list == list)
    }

    /// A GO of the operator's on `list` at `now`, with what they see stand by, and how much of what
    /// they pressed before is not known here to be done: the engine knows what that did. `None`: a
    /// step before it was refused, so nobody can say what it is for.
    pub fn go_seen(&self, list: CueListId, audition: bool, now: f64) -> Option<TransportAction> {
        let lost = self.last_asked(list).is_some_and(|asked| asked.lost);
        let (cue, rev) = self.head_shown(list, now);
        (!lost).then(|| TransportAction::GoSeen {
            list,
            cue,
            rev,
            pending: u32::try_from(self.presses.len()).unwrap_or(u32::MAX),
            audition,
        })
    }

    /// The cue a step of the playhead goes from at `now`: the one the operator put it on last, or
    /// saw it on. [`Leaves::Unknown`]: a GO of theirs, or a cue started, is on its way.
    pub fn step_from(&self, list: CueListId, now: f64) -> Leaves {
        match self.last_asked(list) {
            Some(asked) => asked.leaves,
            None => Leaves::Known(self.head_shown(list, now).0),
        }
    }

    /// Where the playhead of `list` was put last here, if the engine has not said yet that it is
    /// there.
    pub(crate) fn head_on_its_way(&self, list: CueListId) -> Option<Leaves> {
        self.last_asked(list).map(|asked| asked.leaves)
    }

    /// A step from where nobody knows was refused: so is what the operator presses next for it.
    pub(crate) fn lose_head(&mut self, list: CueListId) {
        if let Some(asked) = self.heads_asked.iter_mut().rev().find(|a| a.list == list) {
            asked.lost = true;
        }
    }

    /// The playhead of `list` as the operator has seen it at `now`, and the number of the change
    /// that put it there: one another person made takes a moment to be seen.
    fn head_shown(&self, list: CueListId, now: f64) -> (Option<CueId>, u64) {
        let mut moves = self.unseen_heads.get(&list).into_iter().flatten();
        let unseen = moves.find(|head| head.until.is_none_or(|until| now < until));
        unseen.map_or_else(|| self.head(list), |head| head.from)
    }

    /// The playhead of `list`, and the number of the change that put it there.
    pub(crate) fn head(&self, list: CueListId) -> (Option<CueId>, u64) {
        self.playheads.get(&list).copied().unwrap_or_default()
    }

    fn model_changed(&mut self, revision: u64, upserts: &[Upsert], deletes: &[Delete]) -> Applied {
        if revision <= self.revision {
            return Applied::Ignored;
        }
        // The engine's `document` follows the change, and can come after the edit's `result`: a
        // close looking in between must not find the workspace saved.
        self.document.dirty = true;
        if revision != self.revision + 1 {
            return Applied::Gap;
        }
        for upsert in upserts {
            if let Upsert::Cue { cue, .. } = upsert {
                self.note_files(cue);
            }
        }
        let in_place = deletes.is_empty() && upserts.iter().all(|u| self.fits_in_place(u));
        if in_place {
            for upsert in upserts {
                self.put_in_place(upsert);
            }
        } else {
            if self.workspace.apply_changes(upserts, deletes).is_err() {
                return Applied::Gap;
            }
            self.index = CueIndex::build(&self.workspace);
            self.structure += 1;
            self.go_list.keep(&self.workspace);
        }
        self.revision = revision;
        self.edits += 1;
        Applied::Yes
    }

    /// A number that is another one whenever the file of Video cue `cue` changed, or what the engine
    /// says of it, though it is by now as it was before.
    pub fn file_news(&self, cue: CueId) -> u64 {
        let own = self.files_changed.get(&cue);
        own.copied().unwrap_or(self.files_from)
    }

    fn file_changed(&mut self, cue: CueId) {
        self.file_changes += 1;
        self.files_changed.insert(cue, self.file_changes);
    }

    /// Notes which Video cues of `cue` and those in it come with another file than they have here.
    fn note_files(&mut self, cue: &Cue) {
        if let CueKind::Video { media, .. } = &cue.kind
            && self.cue(cue.id).map(|held| held.kind.media()) != Some(media.as_ref())
        {
            self.file_changed(cue.id);
        }
        if let CueKind::Group { children, .. } = &cue.kind {
            for child in children {
                self.note_files(child);
            }
        }
    }

    /// Whether `upsert` only gives new values to what stands where it says: a cue's edit, which
    /// then costs the cue and not the show. A group brings its children, so it never does.
    fn fits_in_place(&self, upsert: &Upsert) -> bool {
        match upsert {
            Upsert::Cue {
                list,
                parent,
                index,
                cue,
            } => {
                let container = parent.map_or(CueContainer::List(*list), CueContainer::Group);
                !matches!(cue.kind, CueKind::Group { .. })
                    && self.index.container(cue.id) == Some(container)
                    && self.index.position(cue.id) == usize::try_from(*index).ok()
                    && self
                        .cue(cue.id)
                        .is_some_and(|held| !matches!(held.kind, CueKind::Group { .. }))
            }
            Upsert::Settings { .. } => true,
            _ => false,
        }
    }

    fn put_in_place(&mut self, upsert: &Upsert) {
        match upsert {
            Upsert::Cue { cue, .. } => {
                let path = self.index.path(cue.id);
                if let Some(held) = path.and_then(|path| cue_mut(&mut self.workspace, &path)) {
                    *held = (**cue).clone();
                }
            }
            Upsert::Settings { name, settings } => {
                self.workspace.name.clone_from(name);
                self.workspace.settings = (**settings).clone();
            }
            _ => {}
        }
    }

    fn runtime(&mut self, seq: u64, changes: Vec<RuntimeChange>) -> Applied {
        if seq <= self.runtime_seq {
            return Applied::Ignored;
        }
        if seq != self.runtime_seq + 1 {
            return Applied::Gap;
        }
        self.runtime_seq = seq;
        for change in changes {
            self.change(change);
        }
        self.settle_heads();
        Applied::Yes
    }

    fn change(&mut self, change: RuntimeChange) {
        match change {
            RuntimeChange::CueState {
                cue,
                state,
                reason,
                tailing,
                crossfade,
            } => {
                set(&mut self.tailing, cue, tailing);
                set(
                    &mut self.crossfading_out,
                    cue,
                    crossfade == Some(WireCrossfade::Out),
                );
                // A previewed cue has its row already: it keeps its place.
                if !is_active(state) {
                    if !self.previewing.contains(&cue) {
                        self.started.remove(&cue);
                    }
                } else if !is_active(self.state(cue).state) {
                    self.started.entry(cue).or_insert(self.runtime_seq);
                }
                if state == WireCueState::Idle {
                    self.states.remove(&cue);
                } else {
                    self.states.insert(cue, RunState { state, reason });
                }
                if is_running(state) {
                    self.tail_stands.remove(&cue);
                }
                if !is_running(state)
                    && state != WireCueState::Loaded
                    && let Some(stood) = self.progress.remove(&cue)
                {
                    self.tail_stands.insert(cue, stood);
                }
                if !is_active(state) {
                    self.waits.remove(&cue);
                }
                self.forget_refusals(cue);
            }
            RuntimeChange::Problems { cue, problems } => {
                self.problems_changed += 1;
                if problems.is_empty() {
                    self.problems.remove(&cue);
                } else {
                    self.problems.insert(cue, problems);
                }
                self.forget_refusals(cue);
            }
            RuntimeChange::GroupWarning { group, warning } => {
                set(&mut self.group_warnings, group, warning);
            }
            RuntimeChange::Playhead {
                list,
                cue,
                rev,
                active,
                by,
            } => {
                // The same number: the list is the active one now, its playhead where it was.
                if self.playheads.get(&list).is_none_or(|head| head.1 != rev) {
                    self.head_moves(list, by);
                }
                self.playheads.insert(list, (cue, rev));
                if active {
                    self.go_list.moved(list, self.runtime_seq);
                }
            }
            RuntimeChange::Preview {
                cue,
                active,
                fading,
            } => {
                set(&mut self.previews_fading, cue, active && fading);
                set(&mut self.previewing, cue, active);
                if active {
                    self.started.entry(cue).or_insert(self.runtime_seq);
                } else if !is_active(self.state(cue).state) {
                    self.started.remove(&cue);
                }
                if !active && !is_running(self.state(cue).state) {
                    self.progress.remove(&cue);
                }
            }
            RuntimeChange::Played { cue, played } => set(&mut self.played, cue, played),
            RuntimeChange::Auditioning { cue, active } => set(&mut self.auditioning, cue, active),
            RuntimeChange::PlaylistNext { group, cue } => match cue {
                Some(cue) => {
                    self.playlist_next.insert(group, cue);
                }
                None => {
                    self.playlist_next.remove(&group);
                }
            },
            RuntimeChange::GoProtection { active } => self.go_protected = active,
            RuntimeChange::Warning { warning } => self.warned(warning),
            RuntimeChange::ShownTimes(times) => {
                if times.length.is_none() && times.post_wait.is_none() {
                    self.shown_times.remove(&times.cue);
                } else {
                    self.shown_times.insert(times.cue, times);
                }
                self.durations_changed += 1;
            }
            RuntimeChange::MediaDuration(duration) => {
                let held = self.durations.get(&duration.cue);
                if held.and_then(|d| d.picture.as_ref()) != duration.picture.as_ref() {
                    self.file_changed(duration.cue);
                }
                self.durations.insert(duration.cue, duration);
                self.durations_changed += 1;
            }
            RuntimeChange::TimecodeInput(status) => self.timecode_input(status),
        }
    }

    /// The cue's own run is an audition: the engine gives a cue one state, its audition's only while
    /// it does not play in the show. One that is previewed may be the show's.
    pub fn runs_as_audition(&self, cue: CueId) -> bool {
        self.auditioning.contains(&cue) && !self.previewing.contains(&cue)
    }

    fn timecode_input(&mut self, status: TimecodeInputStatus) {
        let list = status.list;
        if status.state == TimecodeInputState::Off {
            self.timecode_inputs.remove(&list);
            self.timecode_run_since.remove(&list);
            return;
        }
        let was = self.timecode_inputs.get(&list).map(|s| s.state);
        let carried = matches!(
            was,
            Some(TimecodeInputState::Running | TimecodeInputState::Freewheel)
        );
        if status.state == TimecodeInputState::Running && !carried {
            self.timecode_run_since.insert(list, next_timecode_order());
        }
        self.timecode_inputs.insert(list, status);
    }

    fn warned(&mut self, warning: WireWarning) {
        match &warning {
            // The protection doing its work, not a fault.
            WireWarning::GoIgnored {
                reason: WireGoIgnored::DoubleGo,
                ..
            } => {
                self.go_blocked += 1;
                return;
            }
            // Nothing went wrong: no cue stood by, a key was pressed twice, a fade had nothing to
            // fade. The show log has them.
            WireWarning::GoIgnored {
                reason: WireGoIgnored::NoCue,
                ..
            }
            | WireWarning::TriggerIgnored { .. }
            | WireWarning::TargetNotRunning { .. } => return,
            _ => {}
        }
        self.runtime_warnings.push_back(warning);
        if self.runtime_warnings.len() > MAX_RUNTIME_WARNINGS {
            self.runtime_warnings.pop_front();
        }
    }

    /// A refusal to start a broken cue is past once the cue can play again.
    fn forget_refusals(&mut self, cue: CueId) {
        let playable = (self.problems(cue).iter()).all(WireProblem::lets_play)
            && self.states.get(&cue).is_none_or(|run| run.reason.is_none());
        if playable {
            self.runtime_warnings
                .retain(|w| !matches!(w, WireWarning::CueBroken { cue: c } if *c == cue));
        }
    }

    fn progressed(
        &mut self,
        items: Vec<ProgressItem>,
        waits: Vec<WaitProgress>,
        patches: Vec<openlab_core::protocol::PatchLiveLevels>,
    ) {
        let mut gauges = HashMap::new();
        for item in items.iter().filter(|i| i.position.is_some()) {
            // A time gone back is a new run: the gauge of the one before is dropped.
            let kept = self
                .gauges
                .remove(&item.cue)
                .filter(|g| g.elapsed().is_none_or(|e| item.elapsed >= e));
            let mut gauge = kept.unwrap_or_else(|| {
                let seed = self.cue(item.cue).and_then(|c| c.kind.playback_rate());
                RateGauge::new(seed.unwrap_or(1.0))
            });
            gauge.take(item.elapsed, item.position);
            gauges.insert(item.cue, gauge);
        }
        self.gauges = gauges;
        // A sound fading out after its cue has ended (a panic) is still reported, and nothing is
        // once all is quiet: taken for the ended cue, the item would stand for good.
        let gone = std::mem::take(&mut self.progress);
        self.progress = items
            .into_iter()
            .filter(|item| {
                let state = self.state(item.cue).state;
                is_running(state)
                    || state == WireCueState::Loaded
                    || self.previewing.contains(&item.cue)
            })
            .map(|item| (item.cue, item))
            .collect();
        for (cue, stood) in gone {
            if !self.progress.contains_key(&cue) && !is_running(self.state(cue).state) {
                self.tail_stands.insert(cue, stood);
            }
        }
        self.waits.clear();
        for wait in waits {
            let both = self.waits.entry(wait.cue).or_default();
            match wait.wait {
                WireWait::PreWait => both.pre = Some(wait),
                WireWait::PostWait => both.post = Some(wait),
            }
        }
        self.patch_levels = patches.into_iter().map(|p| (p.patch, p.levels)).collect();
    }
}

impl Store {
    /// Where a stage's regions go on this computer, in the routes' order, each once: a route's
    /// display by its name (one not connected marked so), or the route with no display here.
    pub fn destinations(&self, stage: &openlab_core::Stage) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for route in self.routes_of(stage) {
            let name = match self.display_of(route.id) {
                Some((display, name)) => {
                    let here = self.displays.iter().find(|d| d.id == display);
                    here.map_or_else(
                        || self.display_elsewhere(route.id, name),
                        |d| d.name.clone(),
                    )
                }
                None => crate::strings::route_no_display(&route.name),
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// The route's name with where it goes on this computer and its turn, as a pop-up of routes
    /// lists it.
    pub fn route_title(&self, route: &openlab_core::OutputRoute) -> String {
        use crate::strings::settings as words;
        let display = match self.display_of(route.id) {
            Some((display, name)) => match self.displays.iter().find(|d| d.id == display) {
                Some(d) => d.name.clone(),
                None => self.display_elsewhere(route.id, name),
            },
            None => words::ROUTE_NO_DISPLAY.to_owned(),
        };
        let mut parts = vec![display];
        if route.rotation != 0 {
            parts.push(words::degrees(route.rotation));
        }
        words::route_title(&route.name, &parts)
    }

    /// Whether a region of the stage goes to a route with a display chosen on this computer.
    pub fn shown_here(&self, stage: &openlab_core::Stage) -> bool {
        self.routes_of(stage)
            .any(|route| self.display_of(route.id).is_some())
    }

    fn routes_of<'a>(
        &'a self,
        stage: &'a openlab_core::Stage,
    ) -> impl Iterator<Item = &'a openlab_core::OutputRoute> {
        let routes = self.workspace().routes.iter();
        routes.filter(|route| stage.regions.iter().any(|r| r.route == Some(route.id)))
    }

    /// The name of a route's display that this computer does not have: another computer's show is
    /// on a display there, unless that says it is missing.
    fn display_elsewhere(&self, route: openlab_core::RouteId, name: &str) -> String {
        use openlab_core::stage_link::RouteState;
        let entry = self.routes.iter().find(|e| e.route == route);
        let missing =
            entry.is_none_or(|e| matches!(e.state, Some(RouteState::DisplayMissing { .. })));
        if self.host.is_some() && !missing {
            name.to_owned()
        } else {
            crate::strings::settings::display_absent(name)
        }
    }

    /// The display chosen for a route on this computer: its id, and its name then.
    fn display_of(&self, route: openlab_core::RouteId) -> Option<(&str, &str)> {
        let entry = self.routes.iter().find(|e| e.route == route)?;
        let chosen = entry.mapping.as_ref()?;
        Some((&chosen.display, &chosen.name))
    }

    /// The rate the cue plays its file at now: what its progress shows, until that is read the
    /// rate it started at; 1 for a cue not reporting.
    pub fn play_rate(&self, id: CueId) -> f64 {
        self.gauges.get(&id).map_or(1.0, |g| g.rate)
    }
}

/// The rate a playing cue's file goes at, read from its progress: the file seconds its position
/// moved over the seconds its elapsed time moved between two reports. A reading counts once the
/// one before agrees (a seek, a skipped slice or a loop's seam moves the position by itself).
#[derive(Clone, Debug)]
struct RateGauge {
    rate: f64,
    last: Option<(f64, f64)>,
    reading: Option<f64>,
}

impl RateGauge {
    /// Two readings this near, as a share, agree.
    const AGREEMENT: f64 = 0.05;

    fn new(seed: f64) -> Self {
        Self {
            rate: seed,
            last: None,
            reading: None,
        }
    }

    fn elapsed(&self) -> Option<f64> {
        self.last.map(|(elapsed, _)| elapsed)
    }

    fn take(&mut self, elapsed: f64, position: Option<f64>) {
        let Some(position) = position.filter(|p| p.is_finite() && elapsed.is_finite()) else {
            return;
        };
        let before = self.last.replace((elapsed, position));
        let Some((last_elapsed, last_position)) = before else {
            return;
        };
        let (gone, moved) = (elapsed - last_elapsed, position - last_position);
        if gone <= 0.001 || moved <= 0.0 {
            self.reading = None;
            return;
        }
        let rate = moved / gone;
        if !openlab_core::rate_ok(rate) {
            self.reading = None;
            return;
        }
        if self
            .reading
            .is_some_and(|r| (rate / r - 1.0).abs() < Self::AGREEMENT)
        {
            self.rate = rate;
        }
        self.reading = Some(rate);
    }
}

fn set(ids: &mut HashSet<CueId>, id: CueId, on: bool) {
    if on {
        ids.insert(id);
    } else {
        ids.remove(&id);
    }
}

/// The cue at an index path: its list, then its place at each level.
fn cue_mut<'w>(workspace: &'w mut Workspace, path: &[usize]) -> Option<&'w mut Cue> {
    let (list, rest) = path.split_first()?;
    let (last, groups) = rest.split_last()?;
    let mut cues = &mut workspace.cue_lists.get_mut(*list)?.cues;
    for at in groups {
        match &mut cues.get_mut(*at)?.kind {
            CueKind::Group { children, .. } => cues = children,
            _ => return None,
        }
    }
    cues.get_mut(*last)
}
