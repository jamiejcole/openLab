// SPDX-License-Identifier: GPL-3.0-or-later

//! Documents: new, open, open-recovery, close, save,
//! save-as and autosave.
//!
//! Nothing here touches the disk on the control thread. Saves and autosaves go to the
//! [`SaveWriter`] thread (the control thread clones the workspace and polls for the answer each
//! tick); reading a show, the recovery check and the recovery scan run on one document worker
//! thread, whose answer comes back through the inbox ([`DocAnswer`]) and is applied here.
//!
//! Several docs: `new`, `open` and `open_recovery` add a
//! doc ([`Control::open_doc`]) beside the ones open, which keep playing. The document
//! worker reads the file (or takes the workspace given) and builds everything the doc needs off
//! the control thread ([`DocParts`]: the workspace, its cue engine with its static problems
//! worked out, the media catalog's cue index), so installing it on the control thread is an
//! insert, the probe jobs and the slot commands. [`Control::close_doc`] stops that doc's cues
//! (Panic twice, a hard stop), frees its mixer slots, clears its autosave when its edits are
//! discarded, and hands the doc to the worker to be dropped there (its preloaded media can be
//! hundreds of megabytes). One read runs at a time engine-wide, and at most [`MAX_DOCS`] docs
//! are open; either limit is `command_refused`. A `relink` folder walk runs on a thread of its
//! own with a slot of its own (one walk at a time), so a walk that takes its whole time budget
//! never holds up an `open` or a `scan_recovery`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::Sender;
use openlab_audio::{CommandKind, Fade};
use openlab_core::protocol::{
    AmbiguousMatch, ErrorBody, ErrorCode, LogKind, LogLevel, MAX_FOLDER_BYTES,
    MAX_RELINK_LIST_BYTES, OkBody, Outcome, RecoveryChoice, RecoveryEntryInfo, RelinkMatch,
    RelinkReport, Request, RequestId, ResultData, ServerMessage, Standby, StandbyHead, WireWarning,
};
use openlab_core::{
    Action, CueEngine, CueListId, EngineConfig, Input, LoadError, LoadedShow, MAX_SHOW_FILE_BYTES,
    MediaRef, PatchId, PathStyle, RecoveryDecision, Relink, Workspace, WorkspaceId, autosave_due,
    decide_recovery, is_absolute, load_show, media_of_cues, portable_ref, recovery_show_path,
    relink_command,
};
use openlab_core::{
    AmbiguousRelink, Command, CommandError, CueId, MediaPaths, RelinkPlan, ValidationIssue,
};

use super::checks::{NoProbes, PlanChecks};
use super::inbox::reply;
use super::media::{Indexed, MediaCatalog, index_workspace};
use super::model::DocModel;
use super::observe::cue_label_of;
use super::qlab::{self, ImportedDevices, QlabChoices};
use super::templates;
use super::{
    Control, ControlConfig, ControlError, Doc, DocCx, DocId, Engine, Inbox, MAX_DOCS, ReplyTx,
    Scope, fail, notice, ok,
};
use crate::persist::{
    AppDirs, Autosaved, BeforeWrite, DocRevision, Holder, Holdings, JobKind, Key,
    MAX_RECOVERY_ENTRIES, PersistError, RecoveryCheck, RecoveryEntry, SaveReport, SaveWriter,
    ScanLimits, check_recovery, file_key, find_in_folder, lexical_key, media_path, modified_ms,
    path_key, read_text, scan_recovery,
};

/// Most `load_repair` notices sent for one opened show; the rest are summed in one more.
const MAX_LOAD_NOTICES: usize = openlab_core::MAX_NOTICES_OF_A_KIND;
/// Document workers abandoned while stuck in a read, at most; beyond this, requests that need
/// to read a file are refused until one of them comes back (each stuck thread is a leaked
/// thread, like a stuck probe worker).
pub(super) const MAX_STUCK_WORKERS: usize = 4;

/// Where "now" in wall-clock milliseconds since the Unix epoch comes from: names backups and
/// dates what is written. The loop's own time is sample time, which stands still while a
/// device is down, so this is separate; tests inject a [`ManualClock`]. It can step (NTP, a
/// date change), so intervals are measured on the monotonic clocks of `ControlConfig`.
#[derive(Clone)]
pub struct EpochClock(Arc<dyn Fn() -> i64 + Send + Sync>);

impl EpochClock {
    pub fn system() -> Self {
        Self(Arc::new(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_millis()).ok())
                .unwrap_or(0)
        }))
    }

    pub fn new(now_ms: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(now_ms))
    }

    pub fn now_ms(&self) -> i64 {
        (self.0)()
    }
}

impl fmt::Debug for EpochClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EpochClock")
    }
}

/// A clock that only moves when told to (virtual time for tests).
#[derive(Clone, Debug, Default)]
pub struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    pub fn new(ms: i64) -> Self {
        Self(Arc::new(AtomicI64::new(ms)))
    }

    pub fn set(&self, ms: i64) {
        self.0.store(ms, Ordering::SeqCst);
    }

    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }

    pub fn clock(&self) -> EpochClock {
        let ms = Arc::clone(&self.0);
        EpochClock::new(move || ms.load(Ordering::SeqCst))
    }
}

/// Called on the writer thread just before each save or autosave runs (tests hold the writer
/// busy in it to show the control thread does not wait for it).
#[derive(Clone)]
pub struct SaveHook(pub Arc<dyn Fn(JobKind) + Send + Sync>);

impl fmt::Debug for SaveHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SaveHook")
    }
}

/// Called on the document worker at the start of each read, and on the relink thread before its
/// walk (tests hold it to simulate a stalled volume).
#[derive(Clone)]
pub struct DocHook(pub Arc<dyn Fn() + Send + Sync>);

impl fmt::Debug for DocHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DocHook")
    }
}

/// A workspace the document worker has read, ready to install.
#[derive(Debug)]
pub struct Loaded {
    workspace: Workspace,
    /// The show file it came from or is bound to; `None` for an autosave restored as untitled.
    path: Option<PathBuf>,
    /// Has changes the show file lacks (restored from an autosave).
    dirty: bool,
    notices: Vec<WireWarning>,
    /// Every repair the load made, logged when the doc is installed (the notices show at most
    /// [`MAX_LOAD_NOTICES`] and point to the log for the rest).
    repairs: Vec<ValidationIssue>,
    /// The autosave set aside from its file that this was restored from: the operator has taken
    /// its contents, so the first save of the doc removes it.
    restored_from: Option<PathBuf>,
    /// A workspace converted from a QLab file: the operator's device choices.
    devices: Option<ImportedDevices>,
    /// Copied from a template: what this machine keeps for the template's id is the new
    /// workspace's too.
    template: Option<WorkspaceId>,
    /// Why the default template is not what opened, for the log.
    template_failed: Option<String>,
}

impl Loaded {
    /// A workspace converted from a QLab file: untitled and unsaved.
    pub(super) fn imported(
        workspace: Workspace,
        notices: Vec<WireWarning>,
        repairs: Vec<ValidationIssue>,
        devices: ImportedDevices,
    ) -> Self {
        Self {
            workspace,
            path: None,
            dirty: true,
            notices,
            repairs,
            restored_from: None,
            devices: Some(devices),
            template: None,
            template_failed: None,
        }
    }

    /// A new workspace: untitled and saved nowhere.
    fn untitled(workspace: Workspace) -> Self {
        Self {
            workspace,
            path: None,
            dirty: false,
            notices: Vec::new(),
            repairs: Vec::new(),
            restored_from: None,
            devices: None,
            template: None,
            template_failed: None,
        }
    }

    /// The blank workspace `New` opens when the default template cannot be read. The message has
    /// what happened before the name (a footer cuts its end) and calls the blank one as the apps do.
    fn blank_instead(workspace: Workspace, name: &str, why: &str) -> Self {
        let message = format!(
            "Empty Workspace opened: default template \"{name}\" could not be used ({why})"
        );
        Self {
            notices: vec![notice("template_unavailable", message.clone(), None)],
            template_failed: Some(message),
            ..Self::untitled(workspace)
        }
    }
}

/// Everything a doc being opened needs, built on the document worker.
pub struct DocParts {
    /// The workspace and a cue engine that has followed it once (its static problems and
    /// playheads worked out) ...
    model: DocModel,
    /// The workspace's weight, counted here rather than on the control thread.
    weight: openlab_core::Weight,
    /// The show file it came from or is bound to; `None` for an autosave restored as untitled.
    path: Option<PathBuf>,
    /// [`file_key`] of `path`.
    show_key: Option<String>,
    /// Has changes the show file lacks (restored from an autosave).
    dirty: bool,
    notices: Vec<WireWarning>,
    repairs: Vec<ValidationIssue>,
    /// ... and what it said doing so, carried out when the doc is installed.
    actions: Vec<Action>,
    /// The list GO was on in an engine that is gone.
    active_list: Option<CueListId>,
    /// When that engine was last heard from (UTC ms).
    last_heard_ms: Option<i64>,
    /// The media catalog's reading of the workspace.
    indexed: Indexed,
    /// The slice-plan checks, every audio cue walked once (no file is probed yet).
    checks: PlanChecks,
    /// The file was saved in Show Mode (SM-01).
    show_mode: bool,
    restored_from: Option<PathBuf>,
    devices: Option<ImportedDevices>,
    template: Option<WorkspaceId>,
    template_failed: Option<String>,
}

impl fmt::Debug for DocParts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocParts")
            .field("path", &self.path)
            .field("dirty", &self.dirty)
            .finish_non_exhaustive()
    }
}

/// Builds a doc's parts from a workspace read (on the document worker).
fn build_parts(loaded: Loaded, config: EngineConfig, standby: Option<Standby>) -> DocParts {
    let Loaded {
        mut workspace,
        path,
        dirty,
        notices,
        repairs,
        restored_from,
        devices,
        template,
        template_failed,
    } = loaded;
    // The live mode is the doc's; the model's workspace never carries it (`Workspace::show_mode`).
    let show_mode = std::mem::take(&mut workspace.show_mode);
    let mut model = DocModel::new(workspace, CueEngine::new(config));
    // Sample 0: nothing runs yet, so what this decides (problems, playheads) does not depend
    // on the time; the control thread hands the engine the real time from its next call on.
    let mut actions = model.handle(Input::Tick, 0);
    let standby = standby.unwrap_or_default();
    actions.extend(stand_by(&mut model, &standby.playheads));
    let show_dir = path.as_deref().and_then(folder_of);
    let mut indexed = index_workspace(model.ws(), show_dir.as_deref());
    indexed.prepare();
    let mut checks = PlanChecks::default();
    checks.check_all(model.ws(), &NoProbes, config.sample_rate());
    DocParts {
        weight: openlab_core::Weight::of(model.ws()),
        model,
        show_key: path.as_deref().map(file_key),
        path,
        dirty,
        notices,
        repairs,
        actions,
        active_list: standby.active_list,
        last_heard_ms: standby.last_heard_ms,
        indexed,
        checks,
        show_mode,
        restored_from,
        devices,
        template,
        template_failed,
    }
}

/// Puts the lists on the cues they stood by on in an engine that is gone. A list or a cue the workspace
/// has no more is passed over, and the list stands as in any show just opened.
fn stand_by(model: &mut DocModel, heads: &[StandbyHead]) -> Vec<Action> {
    if heads.is_empty() {
        return Vec::new();
    }
    let index = openlab_core::CueIndex::build(model.ws());
    // Each list once, whatever the request named how often.
    let heads: BTreeMap<CueListId, Option<CueId>> = heads.iter().map(|h| (h.list, h.cue)).collect();
    let mut actions = Vec::new();
    for (list, cue) in heads {
        let there = cue.is_none_or(|cue| index.list_of(cue) == Some(list));
        if there && model.ws().has_playhead(list) {
            actions.extend(model.handle(Input::SetPlayhead { list, cue }, 0));
        }
    }
    // Nobody moved them now: the last of them does not take GO to its list.
    actions.extend(model.handle(Input::Tick, 0));
    actions
}

/// What a doc opened with [`Control::open_doc`] starts from.
#[derive(Debug)]
pub enum DocSource {
    /// As `new`: a copy of the default template, or a blank workspace.
    New,
    /// A copy of a template, by its checked name (`None`: blank), as `new_from_template`.
    Template(Option<String>),
    /// A show file (as `open`, recovery offer and choice included).
    Open {
        path: PathBuf,
        recovery: Option<RecoveryChoice>,
        standby: Option<Standby>,
    },
    /// An autosave listed by `scan_recovery`, opened dirty (as `open_recovery`): bound to its show
    /// file when that is still there, else untitled.
    Recovery {
        workspace_id: WorkspaceId,
        path_hash: Option<String>,
        modified_ms: Option<i64>,
        standby: Option<Standby>,
    },
    /// A workspace in memory, never saved (tests).
    Workspace(Box<Workspace>),
    /// A QLab workspace file, converted (as `import_qlab`): untitled and unsaved.
    Qlab {
        path: PathBuf,
        choices: Box<QlabChoices>,
    },
}

#[derive(Debug)]
pub enum DocAnswer {
    Loaded {
        ticket: u64,
        loaded: Box<Loaded>,
    },
    /// A doc to add, built off the control thread.
    Built {
        ticket: u64,
        parts: Box<DocParts>,
    },
    /// An autosave newer than the show file exists and the request did not say what to do.
    Offer {
        ticket: u64,
        path: String,
        workspace_name: String,
        modified_ms: i64,
    },
    Entries {
        ticket: u64,
        entries: Vec<RecoveryEntryInfo>,
    },
    /// An autosave file was deleted.
    Discarded {
        ticket: u64,
    },
    /// A request answered with data (`inspect_qlab`).
    Data {
        ticket: u64,
        data: Box<ResultData>,
    },
    /// The folder walk of a `relink`: proposals only, applied on the control thread.
    Relinked {
        ticket: u64,
        found: Box<RelinkFound>,
    },
    Failed {
        ticket: u64,
        code: ErrorCode,
        message: String,
    },
}

/// What the document worker found for a `relink`.
#[derive(Debug)]
pub struct RelinkFound {
    plan: RelinkPlan,
    /// The audio cues' media as the worker's copy of the workspace had them: a proposal is
    /// applied only to a cue that still has that reference (the workspace may have been edited
    /// while the folder was walked).
    before: Vec<(CueId, MediaRef)>,
    /// Missing stage masks and the files found for each.
    masks: Vec<crate::persist::MaskFound>,
    truncated: bool,
    skipped: usize,
}

impl DocAnswer {
    fn ticket(&self) -> u64 {
        match self {
            Self::Loaded { ticket, .. }
            | Self::Built { ticket, .. }
            | Self::Offer { ticket, .. }
            | Self::Entries { ticket, .. }
            | Self::Discarded { ticket }
            | Self::Data { ticket, .. }
            | Self::Relinked { ticket, .. }
            | Self::Failed { ticket, .. } => *ticket,
        }
    }
}

enum DocJob {
    /// A doc to add: its parts are built from what is read, with this cue engine config.
    Open {
        ticket: u64,
        path: PathBuf,
        recovery: Option<RecoveryChoice>,
        standby: Option<Standby>,
        config: EngineConfig,
        /// Filled with `path`'s key before anything is read.
        resolved: Key,
        /// The held files: `already_open` if `path` is one of them under another spelling (a
        /// symlink, `/var` for `/private/var`).
        others: Holdings,
    },
    /// A doc to add, copied from template `name`. `blank`: what opens instead if it cannot be
    /// read (the default template); without it the request fails.
    Template {
        ticket: u64,
        name: String,
        id: WorkspaceId,
        blank: Option<Box<Workspace>>,
        config: EngineConfig,
    },
    /// A doc to add from a workspace already in hand.
    Build {
        ticket: u64,
        loaded: Box<Loaded>,
        config: EngineConfig,
    },
    /// A closed doc, dropped here rather than on the control thread.
    Discard(Box<dyn Send>),
    OpenRecovery {
        ticket: u64,
        /// Filled with the key of the show file the autosave names, before it is bound.
        resolved: Key,
        workspace: WorkspaceId,
        path_hash: Option<String>,
        modified_ms: Option<i64>,
        standby: Option<Standby>,
        config: EngineConfig,
        /// The held files: never bound to one of them.
        others: Holdings,
    },
    Scan {
        ticket: u64,
    },
    /// Read a QLab workspace file for its report.
    InspectQlab {
        ticket: u64,
        path: PathBuf,
    },
    /// A doc to add, converted from a QLab workspace file.
    ImportQlab {
        ticket: u64,
        path: PathBuf,
        choices: Box<QlabChoices>,
        config: EngineConfig,
    },
    /// Delete one autosave file (`discard_recovery`), unless it is the current autosave of one
    /// of the `open` (workspace, show path) docs.
    DiscardRecovery {
        ticket: u64,
        workspace: WorkspaceId,
        path_hash: Option<String>,
        modified_ms: Option<i64>,
        open: Vec<(WorkspaceId, Option<PathBuf>)>,
    },
}

/// The folder walk of a `relink`, on a copy of the workspace (its own thread: [`RelinkWalk`]).
struct RelinkJob {
    ticket: u64,
    workspace: Box<Workspace>,
    show_dir: Option<PathBuf>,
    folder: PathBuf,
    limits: ScanLimits,
}

/// A `relink` walk under way, on its own thread: the request it answers and that thread's
/// flags (the stall check abandons it like a stuck document worker).
struct RelinkWalk {
    pending: PendingDoc,
    flags: Arc<WalkFlags>,
}

/// What the control loop and a relink walk's thread tell each other. Whether the walk finished
/// or was given up is decided once, by whichever side swaps `handover` first, so exactly one
/// side owns the walk's place in the stuck-reader count: a walk that finishes at the instant
/// its timeout passes is either answered or counted stuck and un-counted by its thread, never
/// counted for ever (the thread ends after its walk; nothing else would take it back).
#[derive(Default)]
struct WalkFlags {
    /// `busy` only (a walk has its own thread, so `abandoned` is not used).
    worker: WorkerFlags,
    handover: std::sync::atomic::AtomicU8,
}

const WALKING: u8 = 0;
const WALK_DONE: u8 = 1;
const WALK_ABANDONED: u8 = 2;

impl WalkFlags {
    /// The walk's thread, once its answer is in the inbox: if the stall check gave up on it
    /// first, it counted the walk stuck, and the thread takes that back now.
    fn finish(&self, stuck: &AtomicUsize) {
        if self
            .handover
            .compare_exchange(WALKING, WALK_DONE, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            stuck.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// The stall check gives up on the walk: `true` and the walk counted stuck, or `false`
    /// when the walk has just finished (its answer is in the inbox) and nothing is counted. The
    /// count goes up before the swap, so the thread's take-back can never come first.
    fn abandon(&self, stuck: &AtomicUsize) -> bool {
        stuck.fetch_add(1, Ordering::SeqCst);
        let abandoned = self
            .handover
            .compare_exchange(WALKING, WALK_ABANDONED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        if !abandoned {
            stuck.fetch_sub(1, Ordering::SeqCst);
        }
        abandoned
    }
}

/// What a document request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// The engine's own: a recovery scan.
    Engine,
    /// A doc to add ([`Control::open_doc`]).
    New,
    /// The `relink` of a doc: applied to it when the walk is done, if it is still open; a
    /// `preview` is only reported.
    Relink { doc: DocId, preview: bool },
}

/// What the request being worked on by the document worker is.
struct PendingDoc {
    target: Target,
    ticket: u64,
    id: RequestId,
    reply: ReplyTx,
    /// The show file an `open` reads: claimed while it is read, so a save-as cannot take it.
    path: Option<PathBuf>,
    /// The worker's key of it.
    key: Key,
    /// When the request was handed to the worker ([`ControlConfig::stall_clock`]: a wall-clock
    /// step must neither fail a read early nor hold off its timeout).
    started: Instant,
    /// Time allowed on top of the engine's read timeout: a folder walk has its own time limit,
    /// which the stall check must outwait.
    extra_ms: i64,
    /// The template being read: its name, and for the default one what opens if the read
    /// stalls.
    template: Option<(String, Option<Box<Workspace>>)>,
}

struct PendingSave {
    /// The writer's key of the file.
    key: Key,
    rx: Receiver<Result<SaveReport, PersistError>>,
    revision: u64,
    /// The one thing saved that raises no revision.
    show_mode: bool,
    path: PathBuf,
    /// A Save As into another folder, prepared on the writer thread ([`prepare_move`]).
    moved: Option<MoveStart>,
    waiters: Vec<(RequestId, ReplyTx)>,
}

/// The doc as a Save As into another folder found it: what the writer thread prepares from the
/// copy holds for the doc only while both are unchanged.
struct MoveStart {
    from: Option<PathBuf>,
    /// [`DocModel::edits`] then.
    edits: u64,
}

/// What the writer thread made of the copy a Save As into another folder writes
/// ([`prepare_move`]).
struct Moved {
    /// The copy as written, its media references re-spelled for the new folder (`None`: none
    /// was, or the re-spelling was refused and the copy was written as it was).
    /// With a second copy of it, for the snapshot every client is sent once it is taken up
    /// (cloning 2,000 cues takes the control thread a third of a millisecond), and its weight
    /// (counting it takes the control thread several audio blocks).
    workspace: Option<(Workspace, Workspace, openlab_core::Weight)>,
    /// Some re-spelled reference was relative (older history entries then name wrong paths).
    respelled: bool,
    /// The re-spelling failed part way (logged once the save is answered).
    failure: Option<String>,
    /// The catalog's index of the copy as written, its paths resolved against the new folder
    /// and its entries built ([`Indexed::prepare`]).
    indexed: Indexed,
}

type AutosaveRx = Receiver<Result<Option<Autosaved>, PersistError>>;

/// What the control loop and one document worker tell each other.
#[derive(Default)]
struct WorkerFlags {
    /// The control loop gave up on the worker's read: it leaves once the read returns.
    abandoned: AtomicBool,
    /// The worker is inside a job (set before the read, cleared once its answer is in the
    /// inbox): a timeout while it is not means the answer is on its way, not that it is stuck.
    busy: AtomicBool,
    /// The read is a template's.
    template: AtomicBool,
}

type ClearRx = Receiver<Result<(), PersistError>>;

/// The document worker and the save writer, shared by every workspace.
pub(super) struct Docs {
    writer: Option<SaveWriter>,
    jobs: Sender<DocJob>,
    /// Where new workers take jobs from: every worker shares one queue, so the jobs behind a
    /// stuck read go to the replacement.
    queue: crossbeam_channel::Receiver<DocJob>,
    /// The current worker's flags.
    worker: Arc<WorkerFlags>,
    /// Answers the workers have put in the inbox, ever (tests wait on it).
    answered: Arc<AtomicU64>,
    /// Abandoned workers still stuck in their read.
    stuck: Arc<AtomicUsize>,
    /// Of those, the ones reading a template: `new` does not wait on another.
    stuck_templates: Arc<AtomicUsize>,
    dirs: Option<AppDirs>,
    inbox: Sender<Inbox>,
    hook: Option<DocHook>,
    timeout_ms: i64,
    ticket: u64,
    pending: Option<PendingDoc>,
    /// The `relink` folder walk under way (one at a time, beside `pending`).
    relink: Option<RelinkWalk>,
    /// Autosave removals in flight: they outlive the workspace they were for.
    clears: Vec<ClearRx>,
    /// Saves of docs closed while they were being written: answered when they finish.
    orphans: Vec<PendingSave>,
    /// What this wake let go of ([`Self::discard`]).
    discarded: Vec<Box<dyn Send>>,
    /// Times the worker was handed any (a cost measure for tests).
    discards_handed: u64,
    /// [`ControlConfig::fail_relink_spawn`].
    #[cfg(any(test, feature = "test-support"))]
    fail_relink_spawn: bool,
}

/// One workspace's file state: its saves and autosave in flight, autosave pacing, load notices.
pub(super) struct DocFile {
    /// The show file itself ([`file_key`]), resolved off the control thread at open and at
    /// each save: what the templates thread compares with.
    show_key: Option<String>,
    saves: Vec<PendingSave>,
    autosave: Option<AutosaveRx>,
    /// The show path the autosave in flight writes the recovery file of.
    autosave_path: Option<PathBuf>,
    autosave_failed: bool,
    /// Show paths this workspace was saved away from (Save As), with its id then: their
    /// recovery files may still be on disk, and are this workspace's to remove once a save or
    /// an autosave at the current path holds every edit they do (#383).
    left_paths: Vec<(WorkspaceId, PathBuf)>,
    /// Show paths whose recovery file this doc wrote in this run and no save of it has removed
    /// since. Only these are left behind for removal: a recovery file that was there before
    /// (one the operator chose to keep when opening the show) holds edits that are nowhere else.
    autosaved_at: Vec<PathBuf>,
    /// This doc wrote the recovery file of an untitled workspace in this run.
    autosaved_untitled: bool,
    /// Copied from a template: until it is saved, its cues are in no file but its recovery file
    /// ([`Doc::is_only_copy`]).
    from_template: bool,
    /// Of those, the ones whose recovery file may go now ([`Control::clear_left_autosaves`]
    /// removes them unless another workspace claims the path).
    left_ready: Vec<(WorkspaceId, PathBuf)>,
    /// The autosave set aside from its file that this doc was restored from, until a save.
    restored_from: Option<PathBuf>,
    /// A save has put its contents in the show file: [`Control::clear_left_autosaves`] removes it.
    restored_done: Option<PathBuf>,
    /// The revision last handed to the autosave.
    autosaved_revision: Option<u64>,
    /// When the workspace became dirty, was last autosaved, and (below) last changed, on
    /// [`ControlConfig::autosave_clock`].
    dirty_since: Option<Instant>,
    last_autosave: Option<Instant>,
    /// The revision the next field was last set for, and when the workspace changed to it: the
    /// autosave waits for the workspace to be quiet.
    edit_seen: Option<u64>,
    last_edit: Option<Instant>,
    /// The last autosave's backup failed (said once per run of failures, as `autosave_failed`).
    backup_failed: bool,
    /// Notices about how the workspace was loaded (repairs, recovery), shown with the
    /// workspace-level warnings while it is open.
    pub(super) notices: Vec<WireWarning>,
    /// The broadcast `snapshot` did not fit the outbound channel: send a fresh one when it does.
    pub(super) resend_snapshot: bool,
    /// Saves into another folder whose prepared copy and index were taken up (the others were
    /// worked out again on the control thread). The wake that takes one up leaves every doc's
    /// key changes to the next wake ([`Control::tick`]).
    pub(super) moves_taken_up: u64,
}

impl DocFile {
    pub(super) fn new() -> Self {
        Self {
            moves_taken_up: 0,
            show_key: None,
            saves: Vec::new(),
            autosave: None,
            autosave_path: None,
            autosave_failed: false,
            left_paths: Vec::new(),
            autosaved_at: Vec::new(),
            autosaved_untitled: false,
            from_template: false,
            left_ready: Vec::new(),
            restored_from: None,
            restored_done: None,
            autosaved_revision: None,
            dirty_since: None,
            last_autosave: None,
            edit_seen: None,
            last_edit: None,
            backup_failed: false,
            notices: Vec::new(),
            resend_snapshot: false,
        }
    }

    /// Whether the current recovery file at `path` is this doc's: it wrote it, or is writing it.
    /// One that was there before (an autosave restored into this doc) holds work the operator
    /// has not dropped by dropping this doc's edits.
    fn wrote_autosave_at(&self, path: Option<&Path>) -> bool {
        if self.autosave.is_some() && self.autosave_path.as_deref() == path {
            return true;
        }
        match path {
            Some(path) => self.autosaved_at.iter().any(|p| same_path(p, path)),
            None => self.autosaved_untitled,
        }
    }

    /// This doc's recovery file at `path` was left behind (`ws`: the workspace id it is named by),
    /// if this doc wrote it.
    fn leave(&mut self, ws: WorkspaceId, path: PathBuf) {
        let Some(i) = self.autosaved_at.iter().position(|p| same_path(p, &path)) else {
            return;
        };
        self.autosaved_at.swap_remove(i);
        if !self
            .left_paths
            .iter()
            .any(|(w, p)| *w == ws && same_path(p, &path))
        {
            self.left_paths.push((ws, path));
        }
    }

    /// Every path left behind is held by what is on disk at the current path now.
    fn left_paths_done(&mut self) {
        self.left_ready.append(&mut self.left_paths);
    }

    /// Saves and the autosave in flight: tests wait until it is zero.
    pub(super) fn busy(&self) -> usize {
        self.saves.len() + usize::from(self.autosave.is_some())
    }
}

impl Docs {
    pub(super) fn new(config: &ControlConfig, inbox: Sender<Inbox>) -> Result<Self, ControlError> {
        let writer = match (&config.app_dirs, &config.save_hook) {
            (Some(dirs), Some(hook)) => {
                let hook = Arc::clone(&hook.0);
                Some(SaveWriter::spawn_with_hook(dirs.clone(), move |kind| {
                    hook(kind);
                })?)
            }
            (Some(dirs), None) => Some(SaveWriter::spawn(dirs.clone())?),
            (None, _) => None,
        };
        let (jobs, queue) = crossbeam_channel::unbounded();
        let mut docs = Self {
            writer,
            jobs,
            queue,
            worker: Arc::new(WorkerFlags::default()),
            answered: Arc::new(AtomicU64::new(0)),
            stuck: Arc::new(AtomicUsize::new(0)),
            stuck_templates: Arc::new(AtomicUsize::new(0)),
            dirs: config.app_dirs.clone(),
            inbox,
            hook: config.doc_hook.clone(),
            timeout_ms: i64::try_from(config.doc_timeout.as_millis()).unwrap_or(i64::MAX),
            ticket: 0,
            pending: None,
            relink: None,
            clears: Vec::new(),
            orphans: Vec::new(),
            discarded: Vec::new(),
            discards_handed: 0,
            #[cfg(any(test, feature = "test-support"))]
            fail_relink_spawn: config.fail_relink_spawn,
        };
        docs.spawn_worker()?;
        Ok(docs)
    }

    /// Starts a worker on the shared queue. Never joined: a read stuck on a stalled volume must
    /// not hang shutdown; the thread ends once the control loop (the job sender) is gone and
    /// its current job is done.
    fn spawn_worker(&mut self) -> std::io::Result<()> {
        let flags = Arc::new(WorkerFlags::default());
        self.worker = Arc::clone(&flags);
        let (queue, dirs, inbox, hook, stuck) = (
            self.queue.clone(),
            self.dirs.clone(),
            self.inbox.clone(),
            self.hook.clone(),
            Arc::clone(&self.stuck),
        );
        let answered = Arc::clone(&self.answered);
        let stuck_templates = Arc::clone(&self.stuck_templates);
        thread::Builder::new()
            .name("openlab-docs".into())
            .spawn(move || {
                work(
                    &queue,
                    dirs.as_ref(),
                    &inbox,
                    hook.as_ref(),
                    &flags,
                    (&stuck, &stuck_templates),
                    &answered,
                )
            })
            .map(|_| ())
    }

    /// The read, the relink walk, the autosave removals and closed docs' saves in flight (a
    /// doc's saves: [`DocFile::busy`]).
    pub(super) fn busy(&self) -> usize {
        usize::from(self.pending.is_some())
            + usize::from(self.relink.is_some())
            + self.clears.len()
            + self.orphans.len()
    }

    /// Starts the folder walk of a `relink` on a thread of its own. Never joined, like a
    /// worker: a walk stuck on a stalled volume ends when its read returns, and its answer (a
    /// stale ticket by then) is ignored.
    fn spawn_relink(&self, job: RelinkJob, flags: &Arc<WalkFlags>) -> std::io::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        if self.fail_relink_spawn {
            return Err(std::io::Error::other("thread start refused (test)"));
        }
        let (inbox, hook, stuck, answered, flags) = (
            self.inbox.clone(),
            self.hook.clone(),
            Arc::clone(&self.stuck),
            Arc::clone(&self.answered),
            Arc::clone(flags),
        );
        // Busy from the start: the stall check must not take a walk not yet begun for one
        // whose answer is on its way.
        flags.worker.busy.store(true, Ordering::SeqCst);
        thread::Builder::new()
            .name("openlab-relink".into())
            .spawn(move || {
                if let Some(hook) = &hook {
                    (hook.0)();
                }
                let RelinkJob {
                    ticket,
                    workspace,
                    show_dir,
                    folder,
                    limits,
                } = job;
                let answer = relink_scan(ticket, &workspace, show_dir.as_deref(), &folder, limits);
                deliver(answer, &inbox, &flags.worker, &answered);
                flags.finish(&stuck);
            })
            .map(|_| ())
    }

    /// Has the worker drop `gone` (a closed doc, a replaced workspace), from the end of this wake on
    /// ([`Self::hand_over_discarded`]).
    pub(super) fn discard(&mut self, gone: Box<dyn Send>) {
        self.discarded.push(gone);
    }

    /// See [`Control::discards_handed`].
    pub(super) fn discards_handed(&self) -> u64 {
        self.discards_handed
    }

    /// Hands what the wake let go of to the worker, all at once as the wake ends: freed while the
    /// wake still runs, thousands of strings hold the allocator against it. Dropped here if the
    /// worker is gone.
    pub(super) fn hand_over_discarded(&mut self) {
        if self.discarded.is_empty() {
            return;
        }
        self.discards_handed += 1;
        let gone = std::mem::take(&mut self.discarded);
        drop(self.jobs.send(DocJob::Discard(Box::new(gone))));
    }
}

// ---- The document worker thread -------------------------------------------------------------

fn work(
    jobs: &crossbeam_channel::Receiver<DocJob>,
    dirs: Option<&AppDirs>,
    inbox: &Sender<Inbox>,
    hook: Option<&DocHook>,
    flags: &WorkerFlags,
    stuck: (&AtomicUsize, &AtomicUsize),
    answered: &AtomicU64,
) {
    while let Ok(job) = jobs.recv() {
        if let DocJob::Discard(doc) = job {
            drop(doc);
            continue;
        }
        flags.busy.store(true, Ordering::SeqCst);
        flags
            .template
            .store(matches!(job, DocJob::Template { .. }), Ordering::SeqCst);
        // Said before the read: a template change waits for it.
        if let DocJob::Open { path, resolved, .. } = &job {
            let _ = resolved.set(file_key(path));
        }
        if let Some(hook) = hook {
            (hook.0)();
        }
        let built = |answer: DocAnswer, config: EngineConfig, standby: Option<Standby>| match answer
        {
            DocAnswer::Loaded { ticket, loaded } => DocAnswer::Built {
                ticket,
                parts: Box::new(build_parts(*loaded, config, standby)),
            },
            answer => answer,
        };
        let answer = match job {
            DocJob::Open {
                ticket,
                path,
                recovery,
                standby,
                config,
                others,
                resolved,
            } => {
                let key = resolved.get_or_init(|| file_key(&path));
                if let Some(by) = others.holder(&path, key) {
                    failed(
                        ticket,
                        ErrorCode::AlreadyOpen,
                        format!("{} {}", path.display(), by.why()),
                    )
                } else {
                    built(open(ticket, &path, recovery, dirs), config, standby)
                }
            }
            DocJob::Template {
                ticket,
                name,
                id,
                blank,
                config,
            } => built(
                new_from_template(ticket, &name, id, blank, dirs),
                config,
                None,
            ),
            DocJob::Build {
                ticket,
                loaded,
                config,
            } => DocAnswer::Built {
                ticket,
                parts: Box::new(build_parts(*loaded, config, None)),
            },
            DocJob::Discard(_) => continue,
            DocJob::OpenRecovery {
                ticket,
                workspace,
                path_hash,
                modified_ms,
                standby,
                config,
                others,
                resolved,
            } => built(
                open_recovery(
                    ticket,
                    workspace,
                    path_hash.as_deref(),
                    modified_ms,
                    (&others, &resolved),
                    dirs,
                ),
                config,
                standby,
            ),
            DocJob::Scan { ticket } => scan(ticket, dirs),
            DocJob::InspectQlab { ticket, path } => qlab::inspect(ticket, &path),
            DocJob::ImportQlab {
                ticket,
                path,
                choices,
                config,
            } => built(qlab::import(ticket, &path, &choices), config, None),
            DocJob::DiscardRecovery {
                ticket,
                workspace,
                path_hash,
                modified_ms,
                open,
            } => discard(
                ticket,
                workspace,
                path_hash.as_deref(),
                modified_ms,
                &open,
                dirs,
            ),
        };
        if !post(answer, inbox, flags, stuck, answered) {
            break;
        }
    }
}

/// Puts a worker's answer in the inbox; `false` when the thread is done: the control loop is
/// gone, or it gave up on the request while this was reading (the answer is stale, with another
/// ticket, and the worker leaves the work to its replacement).
fn post(
    answer: DocAnswer,
    inbox: &Sender<Inbox>,
    flags: &WorkerFlags,
    (stuck, stuck_templates): (&AtomicUsize, &AtomicUsize),
    answered: &AtomicU64,
) -> bool {
    let gone = flags.abandoned.load(Ordering::SeqCst);
    let sent = deliver(answer, inbox, flags, answered);
    if gone {
        // After the send: a count of zero means the stale answer is already in the inbox.
        if flags.template.load(Ordering::SeqCst) {
            stuck_templates.fetch_sub(1, Ordering::SeqCst);
        }
        stuck.fetch_sub(1, Ordering::SeqCst);
    }
    sent && !gone
}

/// Puts a worker's or a relink walk's answer in the inbox and counts it; `false` when the
/// control loop is gone.
fn deliver(
    answer: DocAnswer,
    inbox: &Sender<Inbox>,
    flags: &WorkerFlags,
    answered: &AtomicU64,
) -> bool {
    let sent = inbox.send(Inbox::Doc(answer)).is_ok();
    // Not busy before the answer counts: whoever sees the count can rely on `busy` being
    // false already (the answer itself is in the inbox from the send above).
    flags.busy.store(false, Ordering::SeqCst);
    answered.fetch_add(1, Ordering::SeqCst);
    sent
}

pub(super) fn failed(ticket: u64, code: ErrorCode, message: String) -> DocAnswer {
    DocAnswer::Failed {
        ticket,
        code,
        message,
    }
}

/// Reads a show file; the error carries the protocol code.
pub(super) fn read_show_text(path: &Path) -> Result<String, (ErrorCode, String)> {
    read_text(path, MAX_SHOW_FILE_BYTES).map_err(|e| {
        let code = match &e {
            PersistError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
                ErrorCode::NotFound
            }
            PersistError::Io { .. } => ErrorCode::Io,
            _ => ErrorCode::BadShowFile,
        };
        (code, e.to_string())
    })
}

pub(super) fn load_show_text(path: &Path, text: &str) -> Result<LoadedShow, (ErrorCode, String)> {
    load_show(text).map_err(|e| {
        // A file from a newer openLab is not damaged: the app tells the operator to update.
        let code = match e {
            LoadError::TooNew { .. } => ErrorCode::ShowFileTooNew,
            _ => ErrorCode::BadShowFile,
        };
        (code, format!("{}: {e}", path.display()))
    })
}

/// Reads and loads a show file; the error carries the protocol code.
fn read_show(path: &Path) -> Result<LoadedShow, (ErrorCode, String)> {
    load_show_text(path, &read_show_text(path)?)
}

/// The repairs a load made, as notices for the Warnings list. A repair that is also one of its
/// cue's problems (a target, patch, destination or stage gone) is left out: the cue's own entry
/// says it.
pub(super) fn load_notices(shown: &LoadedShow) -> Vec<WireWarning> {
    let told: Vec<&ValidationIssue> = shown
        .warnings
        .iter()
        .filter(|issue| !issue.is_cue_problem())
        .collect();
    let mut notices: Vec<WireWarning> = told
        .iter()
        .take(MAX_LOAD_NOTICES)
        .map(|issue| notice("load_repair", issue.to_string(), issue.cue_id))
        .collect();
    let more = told.len().saturating_sub(MAX_LOAD_NOTICES);
    if more > 0 {
        notices.push(notice(
            "load_repair",
            if more == 1 {
                "1 more problem was found in this workspace's file; see the log".to_owned()
            } else {
                format!("{more} more problems were found in this workspace's file; see the log")
            },
            None,
        ));
    }
    notices
}

/// A new workspace copied from template `name`, with the id `id`.
fn new_from_template(
    ticket: u64,
    name: &str,
    id: WorkspaceId,
    blank: Option<Box<Workspace>>,
    dirs: Option<&AppDirs>,
) -> DocAnswer {
    let read = match dirs {
        Some(dirs) => templates::existing(&dirs.templates_dir(), name)
            .and_then(|t| templates::load_template(&t.path)),
        None => Err((
            ErrorCode::NotFound,
            "there is no application folder".to_owned(),
        )),
    };
    let loaded = match (read, blank) {
        (Ok(shown), _) => {
            let notices = load_notices(&shown);
            let mut workspace = shown.workspace;
            let template = workspace.id;
            workspace.id = id;
            workspace.name = Workspace::UNTITLED.to_owned();
            workspace.show_mode = false;
            Loaded {
                notices,
                repairs: shown.warnings,
                template: Some(template),
                ..Loaded::untitled(workspace)
            }
        }
        // Its own words for a missing one name the template again.
        (Err((ErrorCode::NotFound, _)), Some(blank)) => {
            Loaded::blank_instead(*blank, name, "its file is gone")
        }
        (Err((_, why)), Some(blank)) => Loaded::blank_instead(*blank, name, &why),
        (Err((code, why)), None) => {
            return failed(ticket, code, format!("template \"{name}\": {why}"));
        }
    };
    DocAnswer::Loaded {
        ticket,
        loaded: Box::new(loaded),
    }
}

fn open(
    ticket: u64,
    path: &Path,
    choice: Option<RecoveryChoice>,
    dirs: Option<&AppDirs>,
) -> DocAnswer {
    let shown = match read_show(path) {
        Ok(shown) => shown,
        Err((code, message)) => return failed(ticket, code, message),
    };
    let mut notices = load_notices(&shown);
    let mut repairs = shown.warnings;
    let mut workspace = shown.workspace;
    let mut dirty = false;
    if let Some(dirs) = dirs {
        let report = check_recovery(dirs, workspace.id, path);
        match report.check {
            RecoveryCheck::Offer(offer) => match choice {
                None => {
                    return DocAnswer::Offer {
                        ticket,
                        path: path.to_string_lossy().into_owned(),
                        workspace_name: offer.loaded.workspace.name.clone(),
                        modified_ms: offer.recovery_modified_ms,
                    };
                }
                Some(RecoveryChoice::Restore) => {
                    notices = load_notices(&offer.loaded);
                    repairs = offer.loaded.warnings;
                    workspace = offer.loaded.workspace;
                    dirty = true;
                }
                Some(RecoveryChoice::Ignore) => {}
            },
            RecoveryCheck::Unusable { warning, .. } => {
                notices.push(notice("recovery_unusable", warning, None));
            }
            RecoveryCheck::Stale { .. } | RecoveryCheck::None => {}
        }
        if !report.other_copies.is_empty() {
            notices.push(notice(
                "recovery_other_copies",
                format!(
                    "{} autosave(s) from another copy of this show exist",
                    report.other_copies.len()
                ),
                None,
            ));
        }
    }
    DocAnswer::Loaded {
        ticket,
        loaded: Box::new(Loaded {
            workspace,
            path: Some(path.to_path_buf()),
            dirty,
            notices,
            repairs,
            restored_from: None,
            devices: None,
            template: None,
            template_failed: None,
        }),
    }
}

fn open_recovery(
    ticket: u64,
    workspace: WorkspaceId,
    path_hash: Option<&str>,
    modified_ms: Option<i64>,
    (others, resolved): (&Holdings, &Key),
    dirs: Option<&AppDirs>,
) -> DocAnswer {
    let Some(dirs) = dirs else {
        return failed(
            ticket,
            ErrorCode::NotFound,
            "there is no application folder to recover from".into(),
        );
    };
    let scan = scan_recovery(dirs, MAX_RECOVERY_ENTRIES);
    let entry = scan.entries.iter().find(|e| {
        e.workspace_id == workspace
            && path_hash.is_none_or(|h| e.path_hash.as_deref() == Some(h))
            && modified_ms.is_none_or(|m| e.modified_ms == Some(m))
    });
    let Some(entry) = entry else {
        return failed(
            ticket,
            ErrorCode::NotFound,
            format!("no autosave of workspace {workspace}"),
        );
    };
    let text = match read_show_text(&entry.path) {
        Ok(text) => text,
        Err((code, message)) => return failed(ticket, code, message),
    };
    let shown = match load_show_text(&entry.path, &text) {
        Ok(shown) if shown.workspace.id == workspace => shown,
        Ok(_) => {
            return failed(
                ticket,
                ErrorCode::BadShowFile,
                format!("{} belongs to another workspace", entry.path.display()),
            );
        }
        Err((code, message)) => return failed(ticket, code, message),
    };
    let mut notices = load_notices(&shown);
    let path = named_show_path(&text, entry).filter(|path| {
        // Said before it is bound: a template change waits for it.
        let _ = resolved.set(file_key(path));
        match why_not_bound(path, entry, others) {
            None => true,
            Some(why) => {
                notices.push(notice(
                    "recovery_untitled",
                    format!("restored as an untitled workspace: {why}"),
                    None,
                ));
                false
            }
        }
    });
    DocAnswer::Loaded {
        ticket,
        loaded: Box::new(Loaded {
            notices,
            repairs: shown.warnings,
            workspace: shown.workspace,
            path,
            dirty: true,
            restored_from: entry.stale.then(|| entry.path.clone()),
            devices: None,
            template: None,
            template_failed: None,
        }),
    }
}

/// The show file an autosave says it belongs to, if the file's name agrees: the name is what
/// ties an autosave to a path, so a file renamed or edited by hand binds to nothing.
fn named_show_path(text: &str, entry: &RecoveryEntry) -> Option<PathBuf> {
    let path = recovery_show_path(text).filter(|p| p.len() <= MAX_FOLDER_BYTES)?;
    let path = PathBuf::from(path);
    (path.is_absolute() && entry.path_hash.as_deref() == Some(path_key(&path).as_str()))
        .then_some(path)
}

/// Why a restored autosave stays untitled although it knows its show file `path`; `None`: it can
/// be bound, on what `open` with `restore` asks: the current autosave, newer than the file. A
/// save of a bound doc writes that file, so it must be this workspace's and no other doc's; and
/// its autosaves replace the current one, which a set-aside autosave must not cost.
fn why_not_bound(path: &Path, entry: &RecoveryEntry, others: &Holdings) -> Option<String> {
    let shown = path.display();
    if let Some(by) = others.holder(path, &file_key(path)) {
        return Some(format!("{shown} {}", by.why()));
    }
    if entry.stale {
        return Some("this autosave was set aside from its file".to_owned());
    }
    // A time the platform cannot give counts as new, as in `check_recovery`.
    let autosaved = entry.modified_ms.unwrap_or(i64::MAX);
    if decide_recovery(modified_ms(path), Some(autosaved)) != RecoveryDecision::Offer {
        return Some(format!("{shown} is newer than this autosave"));
    }
    match read_show(path) {
        Ok(show) if show.workspace.id == entry.workspace_id => None,
        Ok(_) => Some(format!("{shown} now holds another workspace")),
        Err((_, message)) => Some(format!("its show file cannot be opened: {message}")),
    }
}

/// Walks `folder` for the files `workspace` lacks (on the relink thread: it can take as long as
/// `limits` allow, and a volume that stops answering is the stall check's business). A folder
/// that is not a folder is `not_found`.
fn relink_scan(
    ticket: u64,
    workspace: &Workspace,
    show_dir: Option<&Path>,
    folder: &Path,
    limits: ScanLimits,
) -> DocAnswer {
    match std::fs::metadata(folder) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return failed(
                ticket,
                ErrorCode::BadRequest,
                format!("{} is not a folder", folder.display()),
            );
        }
        Err(e) => {
            let code = if e.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::NotFound
            } else {
                ErrorCode::Io
            };
            return failed(ticket, code, format!("{}: {e}", folder.display()));
        }
    }
    let found = find_in_folder(workspace, show_dir, folder, limits);
    DocAnswer::Relinked {
        ticket,
        found: Box::new(RelinkFound {
            plan: found.plan,
            masks: found.masks,
            before: media_of_cues(workspace),
            truncated: found.truncated,
            skipped: found.skipped,
        }),
    }
}

/// What a `relink` result lists: the matches and the ambiguous cues' candidates, in cue order,
/// until their paths reach [`MAX_RELINK_LIST_BYTES`] (a cue is listed whole or not at all).
struct Listed {
    /// Bytes of paths listed.
    bytes: usize,
    matches: Vec<RelinkMatch>,
    ambiguous: Vec<AmbiguousMatch>,
    capped: bool,
}

fn list_relinks(matches: &[Relink], ambiguous: &[AmbiguousRelink]) -> Listed {
    let mut listed = Listed {
        bytes: 0,
        matches: Vec::new(),
        ambiguous: Vec::new(),
        capped: false,
    };
    let mut budget = MAX_RELINK_LIST_BYTES;
    let mut take = |bytes: usize| match budget.checked_sub(bytes) {
        Some(left) => {
            budget = left;
            true
        }
        None => false,
    };
    for m in matches {
        if !take(m.new.as_str().len()) {
            listed.capped = true;
            break;
        }
        listed.matches.push(RelinkMatch {
            cue: m.cue,
            file: m.new.as_str().to_owned(),
        });
    }
    for a in ambiguous {
        if listed.capped || !take(a.candidates.iter().map(|c| c.as_str().len()).sum()) {
            listed.capped = true;
            break;
        }
        listed.ambiguous.push(AmbiguousMatch {
            cue: a.cue,
            candidates: a.candidates.iter().map(|c| c.as_str().to_owned()).collect(),
        });
    }
    listed.bytes = MAX_RELINK_LIST_BYTES - budget;
    listed
}

fn scan(ticket: u64, dirs: Option<&AppDirs>) -> DocAnswer {
    let entries = dirs
        .map(|dirs| scan_recovery(dirs, MAX_RECOVERY_ENTRIES).entries)
        .unwrap_or_default()
        .into_iter()
        .map(|e| RecoveryEntryInfo {
            workspace_id: e.workspace_id,
            path_hash: e.path_hash,
            show_name: e.show_name,
            modified_ms: e.modified_ms,
            stale: e.stale,
        })
        .collect();
    DocAnswer::Entries { ticket, entries }
}

fn discard(
    ticket: u64,
    workspace: WorkspaceId,
    path_hash: Option<&str>,
    modified_ms: Option<i64>,
    open: &[(WorkspaceId, Option<PathBuf>)],
    dirs: Option<&AppDirs>,
) -> DocAnswer {
    let Some(dirs) = dirs else {
        return failed(
            ticket,
            ErrorCode::NotFound,
            "there is no application folder to recover from".into(),
        );
    };
    let scan = scan_recovery(dirs, MAX_RECOVERY_ENTRIES);
    let entry = scan.entries.iter().find(|e| {
        e.workspace_id == workspace
            && path_hash.is_none_or(|h| e.path_hash.as_deref() == Some(h))
            && modified_ms.is_none_or(|m| e.modified_ms == Some(m))
    });
    let Some(entry) = entry else {
        return failed(
            ticket,
            ErrorCode::NotFound,
            format!("no autosave of workspace {workspace}"),
        );
    };
    // An open doc writes its current autosave and removes it itself.
    if open
        .iter()
        .any(|(ws, path)| dirs.recovery_path(*ws, path.as_deref()) == entry.path)
    {
        return failed(
            ticket,
            ErrorCode::CommandRefused,
            "that autosave belongs to an open workspace".into(),
        );
    }
    match crate::persist::remove_if_present(&entry.path) {
        Ok(()) => DocAnswer::Discarded { ticket },
        Err(e) => failed(
            ticket,
            ErrorCode::Io,
            format!("could not delete {}: {e}", entry.path.display()),
        ),
    }
}

// ---- The control loop's side ----------------------------------------------------------------

fn persist_code(e: &PersistError) -> ErrorCode {
    match e {
        PersistError::Io { .. } | PersistError::WriterGone | PersistError::Stalled { .. } => {
            ErrorCode::Io
        }
        PersistError::OpenElsewhere(_) => ErrorCode::AlreadyOpen,
        _ => ErrorCode::Internal,
    }
}

/// Ids for a new workspace, from the OS (core draws no randomness).
pub(super) fn random_id() -> uuid::Uuid {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // The OS refused: the time and a counter-free fallback are still unique enough for a
        // workspace that has not been saved anywhere yet.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = nanos.to_le_bytes();
    }
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}

/// A random number for the new workspace's passcode, from the OS; `None` if the OS refused.
fn os_seed() -> Option<u32> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes)
        .is_ok()
        .then(|| u32::from_le_bytes(bytes))
}

/// The seed when the OS gave none: the clock's low bits are as good as a passcode needs to be
/// here (it protects a show nobody has saved yet, and the operator sees and can change it).
fn clock_seed() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    u32::try_from(nanos & u128::from(u32::MAX)).unwrap_or(0)
}

/// A new workspace (WS-02) with QLab's default OSC access: no rights without a passcode, and one
/// 4-digit passcode (from `seed`) with all rights, so a new show is never open to the network.
pub(crate) fn new_workspace(
    id: WorkspaceId,
    list: CueListId,
    patch: PatchId,
    network: openlab_core::NetworkPatchId,
    seed: u32,
) -> Workspace {
    let mut workspace = Workspace::new_empty(id, list, patch, network);
    workspace.settings.osc_access = openlab_core::OscAccess::new_workspace(seed);
    workspace
}

/// Media references of `ws` re-spelled for the folder `new_dir` (WS-03): relative ones so they
/// still name the same files from there, and absolute ones made relative when they lie literally
/// inside `new_dir` (the rule of `portable_ref`; a show saved for the first time holds absolute
/// paths, `docs/file-format.md` section 4.3). An absolute path outside `new_dir` is never touched.
/// The flag is true when a relative reference was re-spelled: only those make older history
/// entries wrong (an absolute reference still names its file when an undo puts it back).
/// Stage masks are media references too and are re-spelled the same way. The command is `None`
/// when nothing changes.
fn rebase(ws: &Workspace, old_dir: Option<&Path>, new_dir: &Path) -> (Option<Command>, bool) {
    let Some(new_dir) = new_dir.to_str() else {
        return (None, false);
    };
    let mut respelled = false;
    let mut moved = |media: &MediaRef| -> Option<MediaRef> {
        if is_absolute(media.as_str()) {
            let new = portable_ref(media.as_str(), Some(new_dir), PathStyle::host());
            return (!is_absolute(new.as_str()) && new != *media).then_some(new);
        }
        let file = media_path(media, old_dir)?;
        let new = openlab_core::rebased_ref(file.to_str()?, Some(new_dir), PathStyle::host());
        let changed = new != *media;
        respelled |= changed;
        changed.then_some(new)
    };
    let relinks: Vec<Relink> = media_of_cues(ws)
        .into_iter()
        .filter_map(|(cue, media)| moved(&media).map(|new| Relink { cue, new }))
        .collect();
    let masks: Vec<Command> = ws
        .stages
        .iter()
        .filter_map(|stage| {
            let new = moved(stage.mask.as_ref()?)?;
            Some(Command::SetStageProperty {
                id: stage.id,
                property: openlab_core::StageProperty::Mask { value: Some(new) },
            })
        })
        .collect();
    if relinks.is_empty() && masks.is_empty() {
        return (None, respelled);
    }
    let mut command = relink_command(ws, &relinks);
    if let Command::Transaction { commands } = &mut command {
        commands.extend(masks);
    }
    (Some(command), respelled)
}

/// The writer thread's part of a Save As from `old_dir` into `new_dir`, done to `copy` before
/// it is written: its media references re-spelled for the new folder ([`rebase`], applied as
/// the relink command it makes, so it is judged as any edit is), its weight counted, and the
/// catalog's entries for the new folder built from it. The control thread then only swaps them
/// in, if the doc has not changed meanwhile.
fn prepare_move(copy: &mut Workspace, old_dir: Option<&Path>, new_dir: &Path) -> Moved {
    let (command, respelled) = rebase(copy, old_dir, new_dir);
    let mut rebased = false;
    let mut failure = None;
    if let Some(command) = command {
        let original = copy.clone();
        let result = copy.apply(command);
        rebased = result.is_ok();
        if let Err(e @ openlab_core::CommandError::RollbackFailed { .. }) = &result {
            failure = Some(format!("relink of the copy being saved: {e}"));
        }
        if !rebased {
            // A refusal changes nothing, but a failed rollback leaves some relinks in the copy:
            // save the workspace as it is.
            *copy = original;
        }
    }
    let mut indexed = index_workspace(copy, Some(new_dir));
    indexed.prepare();
    Moved {
        // A copy past the weight limit is never written: the save refuses a file its open would.
        workspace: rebased.then(|| (copy.clone(), copy.clone(), openlab_core::Weight::of(copy))),
        respelled: rebased && respelled,
        failure,
        indexed,
    }
}

/// Whether two paths name the same file, compared like media paths (case, NFC and `..`
/// ignored): the same show reopened under another spelling is still the same file.
fn same_path(a: &Path, b: &Path) -> bool {
    lexical_key(a) == lexical_key(b)
}

pub(super) fn folder_of(path: &Path) -> Option<PathBuf> {
    path.parent().map(Path::to_path_buf)
}

impl DocCx<'_> {
    /// A save of this doc (`save`, `save_as`); the other document requests are app-scope
    /// ([`Control::app_scope`]).
    /// `others`: what is held besides this doc's own ([`Control::holdings`]),
    /// which this save must not write ([`Control::save`]).
    pub(super) fn doc_request(
        &mut self,
        id: RequestId,
        request: Request,
        to: &ReplyTx,
        others: Holdings,
    ) {
        match request {
            Request::Save => match self.doc.show_path.clone() {
                Some(path) => {
                    self.adopt_stand_in_fonts();
                    self.start_save(id, to, path, others)
                }
                None => fail(
                    to,
                    id,
                    ErrorCode::NoWorkspace,
                    "the workspace has never been saved; use save_as",
                ),
            },
            Request::SaveAs { path } => {
                self.adopt_stand_in_fonts();
                self.start_save(id, to, PathBuf::from(path), others)
            }
            other => fail(
                to,
                id,
                ErrorCode::Internal,
                format!(
                    "{} is not a request of one workspace",
                    super::request_name(&other)
                ),
            ),
        }
    }

    /// Saving a workspace whose Text cues name a font this machine lacks makes those cues take the
    /// default font the stage drew them in meanwhile, so the saved file holds a font that exists
    /// (QLab 5 manual p. 224). One undo step; nothing happens where no font is missing.
    fn adopt_stand_in_fonts(&mut self) {
        let commands: Vec<Command> = self
            .doc
            .model
            .ws()
            .cues()
            .filter_map(|cue| match &cue.kind {
                openlab_core::CueKind::Text { style, .. }
                    if style.font != openlab_core::DEFAULT_FONT
                        && self.eng.fonts.is_missing(&style.font) =>
                {
                    let mut value = serde_json::Map::new();
                    value.insert("font".into(), openlab_core::DEFAULT_FONT.into());
                    Some(Command::SetCueProperty {
                        id: cue.id,
                        property: openlab_core::CueProperty::KindFields { value },
                    })
                }
                _ => None,
            })
            .collect();
        if commands.is_empty() {
            return;
        }
        let now = self.now();
        let command = Command::Transaction { commands };
        let footprint = command.footprint();
        let by = self.edit_by(None, &command);
        let mut edit = self.doc.model.edit();
        let weight = &mut self.doc.weight;
        let result = (self.doc.history).execute_within(by, &mut edit, command, None, weight);
        edit.ended(&footprint, &result);
        match result {
            Ok(true) => {
                self.edited(now, &footprint);
                self.log(
                    LogLevel::Info,
                    "saved with the stand-in font in place of a missing one".into(),
                );
            }
            Ok(false) => {}
            Err(e) => self.partly_changed(now, &e),
        }
    }

    /// Applies a folder walk's matches as one undo step, to the cues that still have the
    /// reference the walk started from, and answers with the counts and whether a limit ended
    /// the walk early. A `preview` changes nothing and lists the matches instead.
    fn apply_relink(&mut self, found: RelinkFound, preview: bool, id: RequestId, to: &ReplyTx) {
        let RelinkFound {
            plan,
            before,
            masks,
            truncated,
            skipped,
        } = found;
        // A mask changed while the folder was walked keeps what it was changed to.
        let masks: Vec<_> = masks
            .into_iter()
            .filter(|m| {
                self.doc
                    .model
                    .ws()
                    .stages
                    .iter()
                    .any(|s| s.id == m.stage && s.mask.as_ref() == Some(&m.was))
            })
            .collect();
        let (mask_moves, mask_left): (Vec<_>, Vec<_>) = masks
            .into_iter()
            .partition(|m| !preview && m.files.len() == 1);
        let current = media_of_cues(self.doc.model.ws());
        let unchanged = |cue: CueId| {
            fn media_of(list: &[(CueId, MediaRef)], cue: CueId) -> Option<&MediaRef> {
                list.iter().find(|(c, _)| *c == cue).map(|(_, r)| r)
            }
            media_of(&before, cue).is_some() && media_of(&before, cue) == media_of(&current, cue)
        };
        let relinks: Vec<Relink> = plan
            .matches
            .into_iter()
            .filter(|m| unchanged(m.cue))
            .collect();
        let listed = list_relinks(if preview { &relinks } else { &[] }, &plan.ambiguous);
        let (relinked, revision) = if preview {
            (0, None)
        } else {
            let relinked = (relinks.len() + mask_moves.len()) as u64;
            let now = self.now();
            let mut command = relink_command(self.doc.model.ws(), &relinks);
            if let Command::Transaction { commands } = &mut command {
                commands.extend(mask_moves.iter().filter_map(|m| {
                    Some(Command::SetStageProperty {
                        id: m.stage,
                        property: openlab_core::StageProperty::Mask {
                            value: Some(m.files.first()?.clone()),
                        },
                    })
                }));
            }
            let footprint = command.footprint();
            let by = self.edit_by(None, &command);
            let mut edit = self.doc.model.edit();
            let weight = &mut self.doc.weight;
            let result = (self.doc.history).execute_within(by, &mut edit, command, None, weight);
            edit.ended(&footprint, &result);
            match result {
                Ok(true) => {
                    self.edited(now, &footprint);
                    self.log(
                        LogLevel::Info,
                        format!(
                            "relinked {relinked} cue(s){}",
                            if truncated { " (search cut short)" } else { "" }
                        ),
                    );
                    (relinked, Some(self.doc.revision))
                }
                Ok(false) => (relinked, Some(self.doc.revision)),
                Err(e) => {
                    self.partly_changed(now, &e);
                    fail(to, id, ErrorCode::CommandRefused, e.to_string());
                    return;
                }
            }
        };
        // The masks' files share the reply's bound on listed paths with the cues'.
        let mut budget = MAX_RELINK_LIST_BYTES.saturating_sub(listed.bytes);
        let mut masks_capped = false;
        let listed_masks: Vec<openlab_core::protocol::MaskMatch> = mask_left
            .into_iter()
            .map(|m| {
                let mut files = Vec::new();
                for f in &m.files {
                    match budget.checked_sub(f.as_str().len()) {
                        Some(left) => {
                            budget = left;
                            files.push(f.as_str().to_owned());
                        }
                        None => masks_capped = true,
                    }
                }
                openlab_core::protocol::MaskMatch {
                    stage: m.stage,
                    files,
                }
            })
            .collect();
        reply(
            to,
            ServerMessage::Result {
                id,
                outcome: Outcome::Ok(OkBody {
                    revision,
                    data: Some(ResultData::Relink(Box::new(RelinkReport {
                        relinked,
                        ambiguous: listed.ambiguous,
                        unmatched: plan.unmatched,
                        truncated,
                        skipped: skipped as u64,
                        matches: listed.matches,
                        capped: listed.capped || masks_capped,
                        masks: listed_masks,
                    }))),
                }),
            },
        );
    }

    /// Stops everything that is running, as Panic pressed twice does, and lets go of every
    /// voice, prime and queued feedback: the doc is closing.
    pub(super) fn stop_everything(&mut self) {
        let now = self.now();
        // A second Panic within the first's fade is a hard stop.
        self.feed(Input::PANIC, now);
        self.feed(Input::PANIC, now);
        self.silence_orphans(Scope::All, now);
        // Whatever the engine did not own any more.
        let floor = self.stop_floor();
        let stops: Vec<_> = self
            .doc
            .voices
            .playing_ids()
            .into_iter()
            .map(|voice| {
                (
                    self.doc.voices.stop_date(voice, now, floor),
                    CommandKind::StopVoice {
                        voice,
                        fade: Fade::NONE,
                    },
                )
            })
            .collect();
        self.send_commands(stops);
        self.drop_auditions(self.doc.auditions.ids(), now);
        self.eng.sweep(self.doc.id, now);
        self.eng.auditions.remove(&self.doc.id);
        self.doc.voices.forget_all();
        self.doc.auditions.forget_all();
        self.doc.deferred.clear();
        self.doc.pending_media.clear();
        self.doc.ready_media.clear();
        self.doc.events.clear();
        self.eng.outputs.pump();
    }

    /// Queues the removal of this doc's own current recovery file behind the writer's current
    /// job: its edits are being dropped.
    fn discard_own_autosave(&mut self) {
        let path = self.doc.show_path.clone();
        if !self.doc.file.wrote_autosave_at(path.as_deref()) {
            return;
        }
        let workspace = self.doc.model.ws().id;
        if let Some(writer) = &self.eng.docs.writer {
            self.eng
                .docs
                .clears
                .push(writer.discard_recovery(workspace, path));
        }
    }

    /// Sends this doc's snapshot to its clients again (its model changed in a way no
    /// `model_changed` describes, or the first broadcast did not fit).
    pub(super) fn resend_snapshot(&mut self) {
        self.resend_snapshot_with(None);
    }

    /// [`Self::resend_snapshot`] with a copy of the workspace made elsewhere, which is used only
    /// if the model has not been edited since `at` (its edit count when the copy was made).
    fn resend_snapshot_with(&mut self, prebuilt: Option<(u64, Workspace)>) {
        self.doc.last_loaded.clear();
        self.doc.last_patch_levels.clear();
        self.doc.timecode_in.resend();
        let (workspace, spare) = match prebuilt {
            Some((at, ws)) if at == self.doc.model.edits() => (Some(ws), None),
            other => (None, other.map(|(_, ws)| ws)),
        };
        if let Some(ws) = spare {
            self.eng.docs.discard(Box::new(ws));
        }
        let snapshot = Box::new(self.doc.snapshot_with(workspace));
        self.doc.file.resend_snapshot = !self
            .eng
            .out
            .send_state(Some(self.doc.id), ServerMessage::Snapshot { snapshot });
    }

    pub(super) fn show_dir(&self) -> Option<PathBuf> {
        self.doc.show_path.as_deref().and_then(folder_of)
    }

    /// What a client sent, made ready to apply (WS-03, ED-05): media paths stored relative to
    /// the show folder when inside it, a raw clipboard turned into cues with fresh ids.
    pub(super) fn prepare_command(&self, command: Command) -> Result<Command, CommandError> {
        let dir = self.show_dir();
        let paths = MediaPaths {
            // A folder that is not UTF-8 cannot be compared with media paths: they stay as given.
            show_dir: dir.as_deref().and_then(Path::to_str),
            style: PathStyle::host(),
        };
        command.prepare(self.doc.model.ws(), &paths, &mut || CueId(random_id()))
    }

    // ---- Saving -----------------------------------------------------------------------------

    fn start_save(&mut self, id: RequestId, to: &ReplyTx, path: PathBuf, others: Holdings) {
        let Some(writer) = &self.eng.docs.writer else {
            fail(
                to,
                id,
                ErrorCode::Io,
                "saving is not available: no application folder",
            );
            return;
        };
        let new_dir = folder_of(&path);
        let old_dir = self.show_dir();
        let moved = self.doc.show_path.as_deref() != Some(path.as_path())
            && new_dir.is_some()
            && new_dir != old_dir;
        // The very workspace is on its way to that file: this save is that one. Only the newest will do: one
        // asked for after it writes something else over it.
        let same = |s: &&mut PendingSave| {
            s.revision == self.doc.revision
                && s.show_mode == self.doc.show_mode
                && s.moved.is_none()
                && s.path == path
        };
        if !moved && let Some(under_way) = self.doc.file.saves.last_mut().filter(same) {
            under_way.waiters.push((id, to.clone()));
            return;
        }
        let show_mode = self.doc.show_mode;
        let copy = self.doc.saved_workspace();
        // Re-spelling 2,000 references and indexing their files for the new folder would take
        // the control thread several audio blocks: the writer thread does it on the copy.
        let (before, moved) = match new_dir.filter(|_| moved) {
            Some(new_dir) => {
                let from = old_dir.clone();
                let before: BeforeWrite = Box::new(move |copy: &mut Workspace| {
                    Box::new(prepare_move(copy, from.as_deref(), &new_dir))
                        as Box<dyn std::any::Any + Send>
                });
                let start = MoveStart {
                    from: old_dir,
                    edits: self.doc.model.edits(),
                };
                (Some(before), Some(start))
            }
            None => (None, None),
        };
        let key = Key::default();
        let rx = writer.save_unless(
            copy,
            path.clone(),
            self.config_clock_ms(),
            self.doc.doc_revision(),
            others,
            Key::clone(&key),
            before,
        );
        self.doc.file.saves.push(PendingSave {
            key,
            rx,
            revision: self.doc.revision,
            show_mode,
            path,
            moved,
            waiters: vec![(id, to.clone())],
        });
    }

    fn config_clock_ms(&self) -> i64 {
        self.eng.config.clock.now_ms()
    }

    /// Collects what the writer thread has finished, and starts an autosave when one is due.
    pub(super) fn docs_tick(&mut self) {
        if self.doc.file.resend_snapshot && self.eng.out.has_room() {
            self.resend_snapshot();
        }
        // The read watchdog and autosave removals are the engine's ([`Control::tick`]).
        self.poll_saves();
        self.poll_autosave();
        self.autosave_if_due();
    }

    fn poll_saves(&mut self) {
        for (save, result) in take_finished(&mut self.doc.file.saves) {
            self.save_done(save, result);
        }
    }

    fn save_done(&mut self, save: PendingSave, result: Result<SaveReport, PersistError>) {
        match result {
            Ok(report) => {
                for warning in report.warnings {
                    self.log(LogLevel::Warn, warning);
                }
                self.saved(&save, report.key, report.prepared);
                for (id, to) in &save.waiters {
                    reply(to, ok(*id, None));
                }
            }
            Err(e) => {
                self.log_kind(
                    LogKind::Document,
                    LogLevel::Error,
                    format!("save failed: {e}"),
                );
                for (id, to) in &save.waiters {
                    fail(to, *id, persist_code(&e), e.to_string());
                }
            }
        }
    }

    /// A save of this workspace is on disk; `prepared` is what the writer thread made of a Save
    /// As into another folder ([`prepare_move`]).
    fn saved(
        &mut self,
        save: &PendingSave,
        key: Option<String>,
        prepared: Option<Box<dyn std::any::Any + Send>>,
    ) {
        // A copy that answered while this save was written still has parts waiting: they go in
        // before the move re-spells the cues, which their check of each cue's file relies on.
        if self.doc.show_path.as_deref() != Some(save.path.as_path()) {
            self.flush_retargets();
        }
        let mut moved = prepared.and_then(|p| match p.downcast::<Moved>() {
            Ok(moved) => Some(moved),
            Err(other) => {
                self.eng.docs.discard(Box::new(other));
                None
            }
        });
        let clean_before = self.doc.revision == save.revision;
        self.doc.saved_revision = save.revision;
        self.record(
            LogKind::Document,
            LogLevel::Info,
            format!("saved {}", save.path.display()),
            None,
            None,
        );
        // The operator took the restored autosave's contents; its set-aside file is done with.
        if let Some(file) = self.doc.file.restored_from.take() {
            self.doc.file.restored_done = Some(file);
        }
        if self.doc.show_path.as_deref() != Some(save.path.as_path()) {
            let old_dir = self.show_dir();
            let ws = self.doc.model.ws().id;
            let file = &mut self.doc.file;
            if let Some(old) = self.doc.show_path.take() {
                file.leave(ws, old);
            }
            // Back at a path it left: that recovery file is the current one again.
            file.left_paths.retain(|(_, p)| !same_path(p, &save.path));
            self.doc.show_path = Some(save.path.clone());
            // A shared show stays shared where it goes, and at no other file.
            self.eng.sharing_at(self.doc, self.doc.sharing);
            // It has a file now: the notice that it had none no longer holds.
            self.doc.file.notices.retain(
                |n| !matches!(n, WireWarning::Notice { code, .. } if code == "recovery_untitled"),
            );
            self.doc.warnings_dirty = true;
            if self.show_dir() != old_dir {
                let start = save.moved.as_ref();
                self.moved_folder(old_dir.as_deref(), moved.take(), start, clean_before);
            }
        }
        // A Save As that, by the time it was answered, moved the doc nowhere new.
        if let Some(unused) = moved {
            self.eng.docs.discard(unused);
        }
        self.doc.file.show_key = key;
        // The save removed the recovery file of its path (and wrote none).
        self.doc
            .file
            .autosaved_at
            .retain(|p| !same_path(p, &save.path));
        if clean_before {
            // No edit since this save began, so no autosave at a path left behind holds one
            // this save does not: their recovery files are redundant (#383). With edits since,
            // they wait for the next save or autosave at this path.
            self.doc.file.left_paths_done();
        }
        if !self.doc.is_dirty() {
            self.doc.file.dirty_since = None;
        }
        self.document();
    }

    /// The workspace now lives in another folder: relative media references are re-spelled so
    /// they still name the same files (as in the copy just saved), and the files are probed
    /// again from the new place. That is not an edit the operator made, so history is cleared
    /// (an undo would bring back a reference that is now wrong) and every client gets a snapshot.
    /// When the doc is as it was when the save began (`start`), what the writer thread made of
    /// the copy (`moved`) is taken up as it is: the copy as written becomes the workspace and its
    /// index the catalog's. Otherwise (an edit, an undo or another save's move came between) the
    /// re-spelling and the index are worked out again here from the doc as it is now.
    fn moved_folder(
        &mut self,
        old_dir: Option<&Path>,
        moved: Option<Box<Moved>>,
        start: Option<&MoveStart>,
        clean_before: bool,
    ) {
        let Some(moved) = moved else {
            self.rebase_here(old_dir, false, clean_before);
            return;
        };
        if let Some(failure) = &moved.failure {
            self.log(LogLevel::Error, failure.clone());
        }
        let unchanged = start.is_some_and(|start| {
            start.edits == self.doc.model.edits() && start.from.as_deref() == old_dir
        });
        if unchanged {
            self.take_up_move(*moved, old_dir, clean_before);
        } else {
            let respelled = moved.respelled;
            self.eng.docs.discard(moved);
            self.rebase_here(old_dir, respelled, clean_before);
        }
    }

    /// [`Self::moved_folder`] from what the writer thread prepared, the doc unchanged since.
    fn take_up_move(&mut self, moved: Moved, old_dir: Option<&Path>, clean_before: bool) {
        let Moved {
            workspace,
            respelled,
            indexed,
            ..
        } = moved;
        self.doc.file.moves_taken_up += 1;
        let changed = workspace.is_some();
        let mut prebuilt = None;
        if let Some((mut ws, mut snapshot_ws, weight)) = workspace {
            // The copy is the workspace with the relinks applied, but for the Show Mode flag,
            // which a save writes from the doc's own (and which weighs the same either way).
            let mut edit = self.doc.model.edit();
            ws.show_mode = edit.show_mode;
            let old = std::mem::replace(&mut *edit, ws);
            drop(edit);
            // Its media references were spelled again: the writer thread counted it again.
            self.doc.weight = weight;
            self.eng.docs.discard(Box::new(old));
            // The snapshot's copy is the same workspace, show mode included.
            snapshot_ws.show_mode = self.doc.model.ws().show_mode;
            prebuilt = Some((self.doc.model.edits(), snapshot_ws));
        }
        let gone = self.doc.media.reset_indexed(self.show_dir(), indexed);
        self.eng.docs.discard(gone);
        self.after_move(
            changed,
            respelled || old_dir.is_some(),
            clean_before,
            prebuilt,
        );
    }

    /// [`Self::moved_folder`] worked out on the control thread from the doc as it is now
    /// (`respelled`: the copy written had a relative reference re-spelled). The live references
    /// are re-spelled from `old_dir` whatever the copy needed: an edit made while it was written,
    /// or a save of the doc as an earlier one left it, may hold references the copy did not.
    fn rebase_here(&mut self, old_dir: Option<&Path>, respelled: bool, clean_before: bool) {
        let mut changed = false;
        let mut respelled = respelled;
        if let Some(new_dir) = self.show_dir() {
            let (command, now_respelled) = rebase(self.doc.model.ws(), old_dir, &new_dir);
            respelled |= now_respelled;
            if let Some(command) = command {
                // The engine is told of the whole workspace (the guard's drop): this clears
                // history and resends every client the model anyway. An edit made while the
                // copy was written can leave no room for the longer spellings: then they are
                // refused, as an edit would be, and the cues show their files missing.
                let result = openlab_core::apply_within(
                    &mut self.doc.model.edit(),
                    command,
                    &mut self.doc.weight,
                );
                self.doc.weight.measure(self.doc.model.ws());
                // A failed rollback leaves some relinks applied: the model did change.
                changed = match &result {
                    Ok(_) => true,
                    Err(e) => matches!(e, openlab_core::CommandError::RollbackFailed { .. }),
                };
                if let Err(e) = result {
                    self.log(LogLevel::Error, format!("relink after the move: {e}"));
                }
            }
        }
        let gone = self.doc.media.reset(self.show_dir(), self.doc.model.ws());
        self.eng.docs.discard(gone);
        self.after_move(changed, respelled || old_dir.is_some(), clean_before, None);
    }

    /// The rest of [`Self::moved_folder`] once the workspace and its catalog have moved:
    /// `changed`, references were re-spelled; `clear_history`, older history entries may then
    /// name wrong files.
    fn after_move(
        &mut self,
        changed: bool,
        clear_history: bool,
        clean_before: bool,
        prebuilt: Option<(u64, Workspace)>,
    ) {
        self.doc.waveforms.reset();
        self.eng.waveform_reader.forget(self.doc.id);
        if changed {
            // An undo can restore an old relative spelling that now resolves against the new
            // folder, so history goes on any move from a known folder. Only the first save of an
            // untitled show keeps it: its references were all absolute and still name their files.
            if clear_history {
                let old = std::mem::take(&mut self.doc.history);
                self.eng.docs.discard(Box::new(old));
            }
            self.doc.revision += 1;
            // The copy on disk has the same references; it lacks only edits made meanwhile.
            if clean_before {
                self.doc.saved_revision = self.doc.revision;
            }
        }
        let inputs = self.sync_workspace(false);
        let now = self.now();
        for input in inputs {
            self.feed(input, now);
        }
        if changed {
            self.resend_snapshot_with(prebuilt);
        }
    }

    fn poll_autosave(&mut self) {
        let Some(rx) = &self.doc.file.autosave else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(PersistError::WriterGone),
        };
        self.doc.file.autosave = None;
        let path = self.doc.file.autosave_path.take();
        match result {
            Ok(autosaved) => {
                self.doc.file.autosave_failed = false;
                let backup_warning = autosaved.as_ref().and_then(|a| a.backup_warning.clone());
                match backup_warning {
                    Some(warning) if !self.doc.file.backup_failed => {
                        self.log(LogLevel::Warn, format!("autosave: {warning}"));
                        self.doc.file.backup_failed = true;
                    }
                    Some(_) => {}
                    None => self.doc.file.backup_failed = false,
                }
                let written = autosaved.map(|a| a.path);
                // Given up unwritten (too many waiting): the only copy is asked for again.
                if written.is_none() && self.doc.is_only_copy() {
                    self.doc.file.autosaved_revision = None;
                }
                // Written at the current path, after every path left behind was left: it holds
                // every edit their recovery files do (#383).
                if written.is_some() && path.is_none() {
                    self.doc.file.autosaved_untitled = true;
                }
                if let (Some(_), Some(path)) = (written, path) {
                    let file = &mut self.doc.file;
                    if !file.autosaved_at.iter().any(|p| same_path(p, &path)) {
                        file.autosaved_at.push(path.clone());
                    }
                    if self.doc.show_path.as_ref() == Some(&path) {
                        file.left_paths_done();
                    } else {
                        // Started before a Save As moved the doc on: left behind at once.
                        let ws = self.doc.model.ws().id;
                        file.leave(ws, path);
                    }
                }
            }
            Err(e) => {
                // A write past the timeout may still land: a removal must queue behind it.
                if matches!(e, PersistError::Stalled { .. }) {
                    let file = &mut self.doc.file;
                    match path {
                        Some(path) if !file.autosaved_at.iter().any(|p| same_path(p, &path)) => {
                            file.autosaved_at.push(path);
                        }
                        Some(_) => {}
                        None => file.autosaved_untitled = true,
                    }
                }
                // Said once per run of failures: it repeats every interval otherwise.
                if !self.doc.file.autosave_failed {
                    self.log(LogLevel::Warn, format!("autosave failed: {e}"));
                }
                self.doc.file.autosave_failed = true;
                // Try the same revision again next time.
                self.doc.file.autosaved_revision = None;
            }
        }
    }

    fn autosave_if_due(&mut self) {
        let now = self.eng.config.autosave_clock.now();
        if self.only_copy_due(now) {
            return self.start_autosave(now);
        }
        if !self.doc.is_dirty() {
            self.doc.file.dirty_since = None;
            return;
        }
        let dirty_since = *self.doc.file.dirty_since.get_or_insert(now);
        if self.doc.file.edit_seen != Some(self.doc.revision) {
            self.doc.file.edit_seen = Some(self.doc.revision);
            self.doc.file.last_edit = Some(now);
        }
        if !self.doc.model.ws().settings.autosave {
            return;
        }
        if self.doc.file.autosave.is_some()
            || self.doc.file.autosaved_revision == Some(self.doc.revision)
        {
            return;
        }
        // Seconds since the workspace became dirty: a time before it counts as that moment.
        let seconds = |t: Instant| t.saturating_duration_since(dirty_since).as_secs_f64();
        let interval = f64::from(self.eng.config.machine.autosave_interval);
        if !autosave_due(
            Some(0.0),
            self.doc.file.last_autosave.map(seconds),
            self.doc.file.last_edit.map(seconds),
            seconds(now),
            interval,
        ) {
            return;
        }
        self.start_autosave(now);
    }

    /// Whether the recovery file of a workspace copied from a template and saved nowhere is to be
    /// written now, edited or not and whatever its autosave box says: at once when it opens, and
    /// after a failed write every autosave interval. Without it an engine crash would lose cues
    /// that the template, changed or deleted since, may no longer hold.
    fn only_copy_due(&self, now: Instant) -> bool {
        let file = &self.doc.file;
        if !self.doc.is_only_copy() || file.autosave.is_some() {
            return false;
        }
        match file.last_autosave {
            None => true,
            // Its edits, once it has some, are the autosave's.
            Some(last) => {
                !self.doc.is_dirty()
                    && file.autosaved_revision != Some(self.doc.revision)
                    && now.saturating_duration_since(last).as_secs()
                        >= u64::from(self.eng.config.machine.autosave_interval)
            }
        }
    }

    fn start_autosave(&mut self, now: Instant) {
        let Some(writer) = &self.eng.docs.writer else {
            return;
        };
        let rx = writer.autosave(
            self.doc.saved_workspace(),
            self.doc.show_path.clone(),
            self.doc.doc_revision(),
            self.config_clock_ms(),
        );
        self.doc.file.autosave = Some(rx);
        self.doc.file.autosave_path.clone_from(&self.doc.show_path);
        self.doc.file.autosaved_revision = Some(self.doc.revision);
        self.doc.file.last_autosave = Some(now);
    }
}

impl Control {
    /// A read past its timeout answers `io` and its worker is replaced; a stalled read of the
    /// default template opens the blank workspace instead.
    pub(super) fn check_stalled_read(&mut self) {
        let Some((id, to, name, blank)) = self.eng.check_stalled_read() else {
            return;
        };
        let config = match self.eng.engine_config(DocId(self.eng.next_doc)) {
            Ok(config) => config,
            Err(e) => return fail(&to, id, ErrorCode::Internal, e.to_string()),
        };
        // Here, not on the worker: a blank workspace is nothing to build.
        let why = "it did not answer in time";
        let parts = build_parts(Loaded::blank_instead(*blank, &name, why), config, None);
        self.install_new(parts, id, &to);
    }
}

impl Engine {
    /// A read that has not answered within the timeout (a volume that stopped answering): the
    /// request fails with `io`, the worker is abandoned (it ends when its read returns; if it
    /// never does, it is one leaked thread, bounded by [`MAX_STUCK_WORKERS`]) and a fresh one
    /// takes over the shared queue.
    /// The answer: the request of a stalled default template read, for [`Control`] to carry out.
    fn check_stalled_read(&mut self) -> Option<(RequestId, ReplyTx, String, Box<Workspace>)> {
        self.check_stalled_walk();
        let stalled = self
            .docs
            .pending
            .as_ref()
            .is_some_and(|p| self.stalled(p, &self.docs.worker));
        if !stalled {
            return None;
        }
        let pending = self.docs.pending.take()?;
        if !matches!(&pending.template, Some((_, Some(_)))) {
            let what = match &pending.template {
                Some((name, _)) => format!("template \"{name}\""),
                None => "the file".to_owned(),
            };
            fail(
                &pending.reply,
                pending.id,
                ErrorCode::Io,
                format!(
                    "reading {what} did not finish within {} s; its volume may have stopped \
                     answering",
                    self.docs.timeout_ms / 1000
                ),
            );
        }
        if self.docs.worker.template.load(Ordering::SeqCst) {
            self.docs.stuck_templates.fetch_add(1, Ordering::SeqCst);
        }
        self.docs.worker.abandoned.store(true, Ordering::SeqCst);
        self.docs.stuck.fetch_add(1, Ordering::SeqCst);
        if let Err(e) = self.docs.spawn_worker() {
            self.log(
                LogLevel::Error,
                format!("could not start a replacement document worker: {e}"),
            );
        }
        self.log(
            LogLevel::Error,
            "a document read stalled; its worker was abandoned".to_owned(),
        );
        let (name, blank) = pending.template?;
        Some((pending.id, pending.reply, name, blank?))
    }

    /// Whether `pending`, worked on by the thread with `flags`, has outlived the timeout (plus
    /// its own allowance). A thread that has answered (the answer is in the inbox, not yet
    /// applied) is not stuck: the request is left to that answer, unless no answer comes for
    /// twice the timeout either (then the thread is gone).
    fn stalled(&self, pending: &PendingDoc, flags: &WorkerFlags) -> bool {
        let elapsed = i64::try_from(
            self.config
                .stall_clock
                .now()
                .saturating_duration_since(pending.started)
                .as_millis(),
        )
        .unwrap_or(i64::MAX);
        let timeout_ms = self.docs.timeout_ms.saturating_add(pending.extra_ms);
        if elapsed < timeout_ms {
            return false;
        }
        flags.busy.load(Ordering::SeqCst) || elapsed >= timeout_ms.saturating_mul(2)
    }

    /// [`Self::check_stalled_read`] for the relink walk: it fails with `io` and its thread is
    /// abandoned (counted as a stuck reader, so requests that read are refused once too many
    /// are stuck). No replacement is needed: each walk has a thread of its own.
    fn check_stalled_walk(&mut self) {
        let stalled = self
            .docs
            .relink
            .as_ref()
            .is_some_and(|w| self.stalled(&w.pending, &w.flags.worker));
        if !stalled {
            return;
        }
        // The walk may have finished this instant: then its answer is in the inbox and the
        // request is left to it.
        let abandoned = self
            .docs
            .relink
            .as_ref()
            .is_some_and(|w| w.flags.abandon(&self.docs.stuck));
        if !abandoned {
            return;
        }
        let Some(walk) = self.docs.relink.take() else {
            return;
        };
        fail(
            &walk.pending.reply,
            walk.pending.id,
            ErrorCode::Io,
            format!(
                "walking the folder did not finish within {} s; its volume may have stopped answering",
                walk.pending.extra_ms.saturating_add(self.docs.timeout_ms) / 1000
            ),
        );
        self.log(
            LogLevel::Error,
            "a relink folder walk stalled; its thread was abandoned".to_owned(),
        );
    }

    /// A save or autosave that has not finished within the document timeout (a volume that
    /// stopped answering) is answered `io` and its writer thread abandoned, so the other
    /// shows go on saving (`SaveWriter::check_stalled`).
    pub(super) fn check_stalled_save(&mut self) {
        let now = self.config.stall_clock.now();
        let timeout = self.config.doc_timeout;
        let Some(writer) = &mut self.docs.writer else {
            return;
        };
        for message in writer.check_stalled(now, timeout) {
            self.log(LogLevel::Error, message);
        }
    }

    pub(super) fn poll_clears(&mut self) {
        let mut waiting = Vec::new();
        for rx in std::mem::take(&mut self.docs.clears) {
            match rx.try_recv() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.log(
                    LogLevel::Warn,
                    format!("could not remove the recovery file of dropped edits: {e}"),
                ),
                Err(TryRecvError::Empty) => waiting.push(rx),
                Err(TryRecvError::Disconnected) => {}
            }
        }
        self.docs.clears = waiting;
    }

    /// Whether a document request may start: only one read at a time engine-wide, and not
    /// while reading is stuck (`reads`: the request needs the document worker).
    fn read_gate(&self, id: RequestId, to: &ReplyTx, reads: bool) -> bool {
        if self.docs.pending.is_some() {
            fail(
                to,
                id,
                ErrorCode::CommandRefused,
                "another document request is still being handled",
            );
            return false;
        }
        !reads || self.stuck_gate(id, to)
    }

    /// Whether a `relink` walk may start: one at a time engine-wide (beside the document
    /// requests, which it never holds up), and not while reading is stuck.
    fn relink_gate(&self, id: RequestId, to: &ReplyTx) -> bool {
        if self.docs.relink.is_some() {
            fail(
                to,
                id,
                ErrorCode::CommandRefused,
                "another relink is still walking a folder",
            );
            return false;
        }
        self.stuck_gate(id, to)
    }

    /// `false` (answered `io`) while [`MAX_STUCK_WORKERS`] readers are stuck.
    fn stuck_gate(&self, id: RequestId, to: &ReplyTx) -> bool {
        if self.docs.stuck.load(Ordering::SeqCst) >= MAX_STUCK_WORKERS {
            fail(
                to,
                id,
                ErrorCode::Io,
                "reading files is stuck: a volume has stopped answering. Try again when it answers, or restart openLab",
            );
            return false;
        }
        true
    }

    fn next_ticket(&mut self, target: Target, id: RequestId, to: &ReplyTx) -> u64 {
        let pending = self.new_pending(target, id, to);
        let ticket = pending.ticket;
        self.docs.pending = Some(pending);
        ticket
    }

    /// A request with a fresh ticket (one counter for the document worker and the relink walk,
    /// so an answer is never taken for the other's).
    fn new_pending(&mut self, target: Target, id: RequestId, to: &ReplyTx) -> PendingDoc {
        self.docs.ticket += 1;
        PendingDoc {
            target,
            ticket: self.docs.ticket,
            id,
            reply: to.clone(),
            path: None,
            key: Key::default(),
            started: self.config.stall_clock.now(),
            extra_ms: 0,
            template: None,
        }
    }

    fn send_job(&mut self, job: DocJob, id: RequestId, to: &ReplyTx) {
        if self.docs.jobs.send(job).is_err() {
            self.docs.pending = None;
            fail(
                to,
                id,
                ErrorCode::Internal,
                "the document worker has stopped",
            );
        }
    }

    /// The cue engine settings for doc `doc`: the loop's rate and block, and a seed of its own
    /// (the first doc's is the configured seed, so a one-doc run is as before). Its playhead
    /// changes are numbered from the time now in milliseconds, which no engine before it reached.
    pub(super) fn engine_config(
        &self,
        doc: DocId,
    ) -> Result<EngineConfig, openlab_core::EngineConfigError> {
        EngineConfig::new(
            self.rate.get(),
            self.block,
            self.config.seed.wrapping_add(doc.0),
        )
        .map(|c| c.with_heads_from(u64::try_from(self.config.clock.now_ms()).unwrap_or(0)))
    }

    /// A new workspace (WS-02) with fresh ids and a passcode from the OS (from the clock, with a
    /// warning, if the OS refused).
    fn fresh_workspace(&mut self) -> Workspace {
        let seed = os_seed().unwrap_or_else(|| {
            self.log(
                LogLevel::Warn,
                "the system random source failed: the new workspace's OSC passcode comes \
                 from the clock, so it is guessable; change it in the workspace settings"
                    .to_owned(),
            );
            clock_seed()
        });
        let mut ws = new_workspace(
            WorkspaceId(random_id()),
            CueListId(random_id()),
            PatchId(random_id()),
            openlab_core::NetworkPatchId(random_id()),
            seed,
        );
        self.add_default_outputs(&mut ws);
        ws.midi_patches = super::midi::default_patches(self.midi.outputs());
        ws.input_patches = self.inputs.default_patches();
        ws
    }
}

pub(super) fn reply_data(to: &ReplyTx, id: RequestId, data: ResultData) {
    reply(
        to,
        ServerMessage::Result {
            id,
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(data),
            }),
        },
    );
}

impl Control {
    /// Opens another doc (WS-02; QLab 5 opens a workspace beside the ones open, which keep
    /// playing): `new`, `open` and `open_recovery` on any connection. The file is read and the
    /// doc built on the document worker; the doc is installed when the answer comes, and the
    /// result (`opened { doc }`) goes to `to` ([`Self::take_opened`] tells its [`DocId`] too).
    /// Refused (`command_refused`) while another document request is being handled, or when
    /// [`MAX_DOCS`] docs are open; a show file that is open already answers `already_open`.
    pub fn open_doc(&mut self, source: DocSource, id: RequestId, to: &ReplyTx) {
        let reads = matches!(
            source,
            DocSource::Open { .. }
                | DocSource::Recovery { .. }
                | DocSource::Qlab { .. }
                | DocSource::Template(Some(_))
        );
        if !self.eng.read_gate(id, to, reads) {
            return;
        }
        if self.docs.len() >= MAX_DOCS {
            fail(
                to,
                id,
                ErrorCode::CommandRefused,
                format!("at most {MAX_DOCS} workspaces can be open at once"),
            );
            return;
        }
        let others = self.holdings(None);
        if let DocSource::Open { path, .. } = &source
            && let Some(by) = others.holder(path, &lexical_key(path))
        {
            fail(
                to,
                id,
                ErrorCode::AlreadyOpen,
                format!("{} {}", path.display(), by.why()),
            );
            return;
        }
        let config = match self.eng.engine_config(DocId(self.eng.next_doc)) {
            Ok(config) => config,
            Err(e) => {
                fail(to, id, ErrorCode::Internal, e.to_string());
                return;
            }
        };
        let job = match source {
            DocSource::Open {
                path,
                recovery,
                standby,
            } => {
                let ticket = self.eng.next_ticket(Target::New, id, to);
                if let Some(pending) = &mut self.eng.docs.pending {
                    pending.path = Some(path.clone());
                }
                let resolved = self
                    .eng
                    .docs
                    .pending
                    .as_ref()
                    .map(|p| Key::clone(&p.key))
                    .unwrap_or_default();
                DocJob::Open {
                    ticket,
                    path,
                    recovery,
                    standby,
                    config,
                    others,
                    resolved,
                }
            }
            DocSource::Recovery {
                workspace_id,
                path_hash,
                modified_ms,
                standby,
            } => {
                let ticket = self.eng.next_ticket(Target::New, id, to);
                // It may bind to any show file, known only once the autosave is read: held with
                // no path, and a template change waits for its key.
                let mut resolved = Key::default();
                if let Some(pending) = &mut self.eng.docs.pending {
                    pending.path = Some(PathBuf::new());
                    resolved = Key::clone(&pending.key);
                }
                DocJob::OpenRecovery {
                    resolved,
                    ticket,
                    workspace: workspace_id,
                    path_hash,
                    modified_ms,
                    standby,
                    config,
                    others,
                }
            }
            DocSource::New => match self.eng.config.machine.default_template.clone() {
                Some(name) => self.default_template_job(name, config, id, to),
                None => {
                    let blank = self.eng.fresh_workspace();
                    self.build_job(Loaded::untitled(blank), config, id, to)
                }
            },
            DocSource::Template(Some(name)) => self.template_job(name, None, config, id, to),
            DocSource::Template(None) => {
                let blank = self.eng.fresh_workspace();
                self.build_job(Loaded::untitled(blank), config, id, to)
            }
            DocSource::Workspace(ws) => self.build_job(Loaded::untitled(*ws), config, id, to),
            DocSource::Qlab { path, choices } => {
                let ticket = self.eng.next_ticket(Target::New, id, to);
                DocJob::ImportQlab {
                    ticket,
                    path,
                    choices,
                    config,
                }
            }
        };
        self.eng.send_job(job, id, to);
    }

    fn build_job(
        &mut self,
        loaded: Loaded,
        config: EngineConfig,
        id: RequestId,
        to: &ReplyTx,
    ) -> DocJob {
        DocJob::Build {
            ticket: self.eng.next_ticket(Target::New, id, to),
            loaded: Box::new(loaded),
            config,
        }
    }

    /// `new` with a default template: read it, unless a template read is stuck already or
    /// no more reads may start, when the blank workspace opens at once.
    fn default_template_job(
        &mut self,
        name: String,
        config: EngineConfig,
        id: RequestId,
        to: &ReplyTx,
    ) -> DocJob {
        let blank = Box::new(self.eng.fresh_workspace());
        if self.eng.docs.stuck_templates.load(Ordering::SeqCst) > 0
            || self.eng.docs.stuck.load(Ordering::SeqCst) >= MAX_STUCK_WORKERS
        {
            let why = "an earlier read is still waiting for its volume";
            return self.build_job(Loaded::blank_instead(*blank, &name, why), config, id, to);
        }
        self.template_job(name, Some(blank), config, id, to)
    }

    fn template_job(
        &mut self,
        name: String,
        blank: Option<Box<Workspace>>,
        config: EngineConfig,
        id: RequestId,
        to: &ReplyTx,
    ) -> DocJob {
        let ticket = self.eng.next_ticket(Target::New, id, to);
        if let Some(pending) = &mut self.eng.docs.pending {
            pending.template = Some((name.clone(), blank.clone()));
        }
        DocJob::Template {
            ticket,
            name,
            id: WorkspaceId(random_id()),
            blank,
            config,
        }
    }

    /// Every show file that is held, and by whom, less what doc `except` holds itself: the one
    /// answer every request that opens, saves, renames or deletes such a file asks.
    pub(super) fn holdings(&self, except: Option<DocId>) -> Holdings {
        let mut held = Holdings::default();
        for doc in self.docs.iter().filter(|d| Some(d.id) != except) {
            if let Some(path) = &doc.show_path {
                let key = doc.file.show_key.clone();
                let key = key.map_or_else(Key::default, |k| Key::new(k.into()));
                held.add(Holder::Open, path.clone(), key);
            }
            for save in &doc.file.saves {
                held.add(Holder::Saving, save.path.clone(), Key::clone(&save.key));
            }
        }
        for save in &self.eng.docs.orphans {
            held.add(
                Holder::ClosedSaving,
                save.path.clone(),
                Key::clone(&save.key),
            );
        }
        if let Some(pending) = &self.eng.docs.pending
            && let Some(path) = &pending.path
        {
            held.add(Holder::Opening, path.clone(), Key::clone(&pending.key));
        }
        for (path, key) in self.templates_changing() {
            held.add(Holder::TemplateChange, path, key);
        }
        held
    }

    /// Removes the current autosave of the show paths docs were saved away from, once their edits
    /// are on disk at the doc's new path (#383): Save As left the old path's autosave, which is
    /// offered again (same workspace id, another path) though it holds nothing new. Autosaves set
    /// aside from that path stay: an earlier run wrote them and they may hold the newest work. A path a doc
    /// holds, is saving to, or an open is reading is kept for now: its recovery file may be that
    /// doc's. It is looked at again after the next save or autosave.
    pub(super) fn clear_left_autosaves(&mut self) {
        for i in 0..self.docs.len() {
            if let Some(doc) = self.docs.get_mut(i)
                && let Some(file) = doc.file.restored_done.take()
                && let Some(writer) = &self.eng.docs.writer
            {
                let workspace = doc.model.ws().id;
                self.eng
                    .docs
                    .clears
                    .push(writer.remove_set_aside(workspace, file));
            }
            let Some(doc) = self.docs.get_mut(i) else {
                continue;
            };
            if doc.file.left_ready.is_empty() {
                continue;
            }
            let ready = std::mem::take(&mut doc.file.left_ready);
            let mut kept = Vec::new();
            for (workspace, path) in ready {
                match &self.eng.docs.writer {
                    Some(writer)
                        if self
                            .holdings(None)
                            .holder(&path, &lexical_key(&path))
                            .is_none() =>
                    {
                        self.eng
                            .docs
                            .clears
                            .push(writer.discard_recovery(workspace, Some(path)))
                    }
                    // Tried again after the next save or autosave.
                    Some(_) => kept.push((workspace, path)),
                    None => {}
                }
            }
            if let Some(doc) = self.docs.get_mut(i) {
                for entry in kept {
                    if !doc.file.left_paths.contains(&entry) {
                        doc.file.left_paths.push(entry);
                    }
                }
            }
        }
    }

    /// `save` and `save_as` of doc `doc`: refused with `already_open` when the target is held
    /// ([`Self::holdings`]); the writer asks again by the file's identity before it writes (a
    /// symlink or other spelling of the same file).
    pub(super) fn save(
        &mut self,
        doc: DocId,
        id: RequestId,
        request: Request,
        to: &ReplyTx,
    ) -> super::Flow {
        let mut others = self.holdings(Some(doc));
        match &request {
            Request::SaveAs { path } => {
                let path = Path::new(path);
                if let Some(by) = others.holder(path, &lexical_key(path)) {
                    fail(
                        to,
                        id,
                        ErrorCode::AlreadyOpen,
                        format!("{} {}", path.display(), by.why()),
                    );
                    return super::Flow::Continue;
                }
            }
            // A change to the template this doc has open is refused, for the doc holds it.
            _ => others = others.without(Holder::TemplateChange),
        }
        match self.cx_of(doc) {
            Some(mut cx) => cx.doc_request(id, request, to, others),
            None => fail(to, id, ErrorCode::NoWorkspace, "no workspace is open"),
        }
        super::Flow::Continue
    }

    /// `relink` of doc `doc` (WS-03, NFR-04): the folder is walked on a thread of its own, on a
    /// copy of the workspace, so the control thread does no disk I/O and a slow volume holds up
    /// nothing but this answer: `open`, `scan_recovery` and saves go on meanwhile. The matches
    /// are applied as one undoable edit when the walk is done ([`Self::relinked`]). Refused
    /// (`command_refused`) while another relink is walking.
    pub(super) fn relink(
        &mut self,
        doc: DocId,
        id: RequestId,
        folder: String,
        preview: bool,
        to: &ReplyTx,
    ) {
        if !self.eng.relink_gate(id, to) {
            return;
        }
        let Some(d) = self.docs.iter().find(|d| d.id == doc) else {
            fail(to, id, ErrorCode::NoWorkspace, "no workspace is open");
            return;
        };
        let (workspace, show_dir) = (
            Box::new(d.model.ws().clone()),
            d.show_path.as_deref().and_then(folder_of),
        );
        let limits = self.eng.config.relink_limits;
        let mut pending = self
            .eng
            .new_pending(Target::Relink { doc, preview }, id, to);
        pending.extra_ms = i64::try_from(limits.max_duration.as_millis()).unwrap_or(i64::MAX);
        let job = RelinkJob {
            ticket: pending.ticket,
            workspace,
            show_dir,
            folder: PathBuf::from(folder),
            limits,
        };
        let flags = Arc::new(WalkFlags::default());
        match self.eng.docs.spawn_relink(job, &flags) {
            Ok(()) => self.eng.docs.relink = Some(RelinkWalk { pending, flags }),
            Err(e) => fail(
                to,
                id,
                ErrorCode::Internal,
                format!("could not start the folder walk: {e}"),
            ),
        }
    }

    /// The walk is done: apply what it found to the doc, if it is still open.
    fn relinked(
        &mut self,
        doc: DocId,
        found: RelinkFound,
        preview: bool,
        id: RequestId,
        to: &ReplyTx,
    ) {
        match self.cx_of(doc) {
            Some(mut cx) => cx.apply_relink(found, preview, id, to),
            None => fail(to, id, ErrorCode::NoWorkspace, "the workspace was closed"),
        }
    }

    /// `inspect_qlab` (app-scope): reads a QLab workspace file for its report, on the
    /// document worker.
    pub(super) fn inspect_qlab(&mut self, path: PathBuf, id: RequestId, to: &ReplyTx) {
        if !self.eng.read_gate(id, to, true) {
            return;
        }
        let ticket = self.eng.next_ticket(Target::Engine, id, to);
        self.eng
            .send_job(DocJob::InspectQlab { ticket, path }, id, to);
    }

    /// `scan_recovery` (app-scope): the recovery files, read on the document worker.
    pub(super) fn scan_recovery(&mut self, id: RequestId, to: &ReplyTx) {
        if !self.eng.read_gate(id, to, true) {
            return;
        }
        let ticket = self.eng.next_ticket(Target::Engine, id, to);
        self.eng.send_job(DocJob::Scan { ticket }, id, to);
    }

    /// `discard_recovery` (app-scope): deletes one autosave file, on the document worker.
    pub(super) fn discard_recovery(
        &mut self,
        workspace: WorkspaceId,
        path_hash: Option<String>,
        modified_ms: Option<i64>,
        id: RequestId,
        to: &ReplyTx,
    ) {
        if !self.eng.read_gate(id, to, true) {
            return;
        }
        let open = self
            .docs
            .iter()
            .flat_map(|d| {
                let ws = d.model.ws().id;
                [(ws, d.show_path.clone()), (ws, None)]
            })
            .collect();
        let ticket = self.eng.next_ticket(Target::Engine, id, to);
        self.eng.send_job(
            DocJob::DiscardRecovery {
                ticket,
                workspace,
                path_hash,
                modified_ms,
                open,
            },
            id,
            to,
        );
    }

    /// The document worker's (or the relink walk's) answer, for the request it is for (a doc
    /// being added, a scan, a relink).
    pub(super) fn doc_answer(&mut self, answer: DocAnswer) {
        let ticket = answer.ticket();
        let docs = &mut self.eng.docs;
        let Some(pending) = docs.pending.take_if(|p| p.ticket == ticket).or_else(|| {
            docs.relink
                .take_if(|w| w.pending.ticket == ticket)
                .map(|w| w.pending)
        }) else {
            // A stale answer (its request timed out): a doc built for it is dropped off the
            // control thread like a closed one.
            if let DocAnswer::Built { parts, .. } = answer {
                self.eng.docs.discard(parts);
            }
            return;
        };
        let (id, to) = (pending.id, &pending.reply);
        match (pending.target, answer) {
            (_, DocAnswer::Failed { code, message, .. }) => fail(to, id, code, message),
            (Target::Engine, DocAnswer::Entries { entries, .. }) => {
                reply_data(to, id, ResultData::RecoveryEntries { entries });
            }
            (Target::Engine, DocAnswer::Discarded { .. }) => reply(to, ok(id, None)),
            (Target::Engine, DocAnswer::Data { data, .. }) => reply_data(to, id, *data),
            (Target::New, DocAnswer::Built { parts, .. }) => self.install_new(*parts, id, to),
            (Target::Relink { doc, preview }, DocAnswer::Relinked { found, .. }) => {
                self.relinked(doc, *found, preview, id, to);
            }
            (
                Target::New,
                DocAnswer::Offer {
                    path,
                    workspace_name,
                    modified_ms,
                    ..
                },
            ) => reply_data(
                to,
                id,
                ResultData::RecoveryOffer {
                    path,
                    workspace_name,
                    modified_ms,
                },
            ),
            (_, answer) => {
                // Cannot happen: each job has its own kind of answer.
                if let DocAnswer::Built { parts, .. } = answer {
                    self.eng.docs.discard(parts);
                }
                fail(
                    to,
                    id,
                    ErrorCode::Internal,
                    "the document worker answered another request",
                );
            }
        }
    }

    /// Installs a doc built off the control thread: an insert, its probe jobs, its slot
    /// commands and its first reports, so it costs no audio block. The
    /// requester gets `opened { doc }`; a connection bound to the doc gets its snapshot.
    fn install_new(&mut self, parts: DocParts, id: RequestId, to: &ReplyTx) {
        if self.docs.len() >= MAX_DOCS {
            fail(
                to,
                id,
                ErrorCode::CommandRefused,
                format!("at most {MAX_DOCS} workspaces can be open at once"),
            );
            self.eng.docs.discard(Box::new(parts));
            return;
        }
        // Another doc may have been saved to this path while it was read.
        // Not against a template change: one that could cross this open waited for its key, or
        // will find the doc, and is refused itself.
        let held = self.holdings(None).without(Holder::TemplateChange);
        if let Some(path) = &parts.path
            && let Some(by) = held.holder(path, &lexical_key(path))
        {
            fail(
                to,
                id,
                ErrorCode::AlreadyOpen,
                format!("{} {}", path.display(), by.why()),
            );
            self.eng.docs.discard(Box::new(parts));
            return;
        }
        let Some(doc_id) = self.eng.take_doc_id() else {
            fail(
                to,
                id,
                ErrorCode::CommandRefused,
                "no more workspaces can be opened in this run",
            );
            self.eng.docs.discard(Box::new(parts));
            return;
        };
        let DocParts {
            mut model,
            weight,
            path,
            show_key,
            mut dirty,
            notices,
            repairs,
            actions,
            active_list,
            last_heard_ms,
            indexed,
            checks,
            show_mode,
            restored_from,
            devices,
            template,
            template_failed,
        } = parts;
        // A copy of an open show (a Finder duplicate) has its workspace id: QLab 5 gives the
        // copy a fresh one and marks it unsaved. Ids must be unique: autosaves, OSC
        // `/workspace/{id}` and the app's windows go by them.
        let duplicate = self.docs.iter().any(|d| d.model.ws().id == model.ws().id);
        if duplicate {
            // The engine's first call saw the old id; the edit tells it.
            model.edit().id = WorkspaceId(random_id());
            dirty = true;
        }
        // The device may have come back with another block size while the doc was built.
        if model.engine().config().lookahead() != self.eng.block
            && let Err(e) = model.set_lookahead(self.eng.block)
        {
            self.eng.log(
                LogLevel::Error,
                format!("cue engine lookahead not set: {e}"),
            );
        }
        let show_dir = path.as_deref().and_then(folder_of);
        let mut media = MediaCatalog::new(
            self.eng.pool.handle(doc_id),
            show_dir,
            self.eng.config.preload_budget,
        );
        let leftover = media.sync_indexed(indexed);
        self.eng.docs.discard(leftover);
        // The checks walked the workspace already, and no file has answered since: what the
        // catalog noted for them is in them.
        let _ = media.take_plan_changes();
        let mut doc = Doc::new(&self.eng, doc_id, model, weight, path, media);
        doc.checks = checks;
        doc.show_mode = show_mode;
        // Passed over if it is gone or a cart, as whenever it is read.
        doc.active_list = active_list.or(doc.active_list);
        doc.wall_clock_watched = last_heard_ms.map(|ms| ms.div_euclid(1000));
        doc.file.show_key = show_key;
        doc.file.notices = notices;
        doc.file.restored_from = restored_from;
        doc.file.from_template = template.is_some();
        doc.revision = 1;
        doc.saved_revision = if dirty { 0 } else { 1 };
        self.docs.push(doc);
        // Before the doc's patches first resolve, so it plays on the template's devices.
        let workspace = self
            .docs
            .iter()
            .find(|d| d.id == doc_id)
            .map(|d| d.model.ws().id);
        if let (Some(template), Some(workspace)) = (template, workspace)
            && self
                .eng
                .config
                .machine
                .workspaces
                .contains_key(&template.to_string())
            && self.eng.config.machine.copy_workspace(template, workspace)
        {
            self.eng.save_machine();
        }
        // Before the doc's patches first resolve, so the default mapping leaves them alone.
        if let Some(devices) = devices {
            self.apply_imported_devices(doc_id, devices);
        }
        self.docs_changed();
        let Some(mut cx) = self.cx_of(doc_id) else {
            return;
        };
        cx.log_kind(
            LogKind::Document,
            LogLevel::Info,
            match &cx.doc.show_path {
                Some(p) => format!("workspace opened: {}", p.display()),
                None => "workspace opened: untitled".to_owned(),
            },
        );
        // Every repair, the ones past the Warnings list's share included, one line each. Labels
        // come from one walk of the cues: a lookup per repair would cost repairs x cues on the
        // control thread, which a large damaged show turns into seconds without GO.
        let wanted: HashSet<CueId> = repairs.iter().filter_map(|issue| issue.cue_id).collect();
        let labels: HashMap<CueId, String> = if wanted.is_empty() {
            HashMap::new()
        } else {
            cx.doc
                .model
                .ws()
                .cues()
                .filter(|cue| wanted.contains(&cue.id))
                .map(|cue| (cue.id, cue_label_of(cue)))
                .collect()
        };
        for issue in &repairs {
            let message = match issue.cue_id {
                Some(cue) => {
                    let label = labels
                        .get(&cue)
                        .cloned()
                        .unwrap_or_else(|| format!("cue {cue}"));
                    format!("on opening, {label}: {}", issue.described())
                }
                None => format!("on opening: {}", issue.described()),
            };
            cx.record(
                LogKind::Document,
                LogLevel::Info,
                message,
                issue.cue_id,
                None,
            );
        }
        if let Some(message) = template_failed {
            cx.record(LogKind::Document, LogLevel::Warn, message, None, None);
        }
        if duplicate {
            cx.log(
                LogLevel::Info,
                "a workspace with the same id is open already (a copy of a show?): this one \
                 gets a new id and is unsaved"
                    .to_owned(),
            );
        }
        let now = cx.now();
        for input in cx.execute(&actions, now) {
            cx.feed(input, now);
        }
        let mut inputs = vec![Input::Tick];
        inputs.extend(cx.sync_workspace(true));
        for input in inputs {
            cx.feed(input, now);
        }
        cx.doc.warnings_dirty = false;
        cx.refresh_warnings();
        reply_data(to, id, ResultData::Opened { doc: doc_id });
        self.eng.opened.push((id, doc_id));
        self.publish_workspaces();
        self.eng.outputs.pump();
    }

    /// Closes doc `doc` (WS-02): refused with `unsaved_changes` while it has unsaved edits,
    /// unless `discard_changes` (then its autosave is removed, after any write of it still in
    /// flight). Its cues stop at once (Panic twice: a hard stop), its voices' late events are
    /// ignored from now on, its mixer slots are zeroed and freed, and it is dropped off the
    /// control thread. The other docs play on untouched. Its clients get `closed { doc }`.
    pub fn close_doc(&mut self, doc: DocId, discard_changes: bool) -> Result<(), ErrorBody> {
        self.remove_doc(doc, discard_changes)?;
        self.closed(doc);
        Ok(())
    }

    /// Tells everyone doc `doc` is gone: its connections get `closed` (the network layer then
    /// closes them), the app connections the list without it. After the reply to a `close`, so
    /// the requester has its result before its connection ends.
    pub(super) fn closed(&mut self, doc: DocId) {
        self.eng.announce_closed(doc);
        if let Some(osc) = &self.eng.config.osc {
            osc.publish_go_window(doc, None);
            osc.publish_playlist_currents(doc, std::iter::empty());
        }
        self.publish_workspaces();
    }

    /// [`Self::close_doc`] without telling anyone.
    pub(super) fn remove_doc(
        &mut self,
        doc: DocId,
        discard_changes: bool,
    ) -> Result<(), ErrorBody> {
        let Some(index) = self.docs.iter().position(|d| d.id == doc) else {
            return Err(ErrorBody::new(
                ErrorCode::NoWorkspace,
                format!("workspace {doc} is not open"),
            ));
        };
        {
            let Some(mut cx) = self.cx_of(doc) else {
                return Err(ErrorBody::new(
                    ErrorCode::NoWorkspace,
                    format!("workspace {doc} is not open"),
                ));
            };
            if cx.doc.is_dirty() && !discard_changes {
                return Err(ErrorBody::new(
                    ErrorCode::UnsavedChanges,
                    "the workspace has unsaved changes; save them or discard them",
                ));
            }
            if cx.doc.is_dirty() || cx.doc.is_only_copy() {
                cx.discard_own_autosave();
            }
            cx.stop_everything();
            cx.log_kind(
                LogKind::Document,
                LogLevel::Info,
                match &cx.doc.show_path {
                    Some(p) => format!("workspace closed: {}", p.display()),
                    None => "workspace closed: untitled".to_owned(),
                },
            );
        }
        self.eng.copies.stop_doc(doc);
        let mut closed = self.docs.remove(index);
        closed.media.leave_budget();
        self.eng.drop_doc_pictures(doc);
        self.eng.drop_audition_pictures(doc);
        self.eng.forget_unplaced(closed.model.ws().id);
        self.docs_changed();
        // Dated after the stops the panic sent (at `now` too): the slots go silent as the
        // voices on them end.
        let now = self.eng.now();
        self.eng.drop_output_chains(doc, now);
        let commands = self.eng.patches.release_doc(doc, now);
        self.eng.send_on(now, commands);
        for (when, later) in self.eng.patches.take_later() {
            self.eng.send_on(when, later);
        }
        // Its slots may be a waiting patch's in another doc.
        self.mark_warnings_dirty();
        self.eng.voice_ids.retain(|_, owner| owner != doc);
        self.eng.observe.reset(doc);
        self.eng.watch.leave(doc);
        let claims = self.eng.pool.leave(doc);
        self.eng.waveform_reader.forget(doc);
        self.eng.mapping_warned.retain(|(d, _, _, _)| *d != doc);
        // A device only its patches played on closes.
        self.eng.outputs_dirty = true;
        // Saves under way still finish on the writer and are answered then.
        self.eng
            .docs
            .orphans
            .extend(std::mem::take(&mut closed.file.saves));
        self.eng.docs.discard(Box::new(closed));
        if let Some(unwatched) = self.eng.watch.take_gone() {
            self.eng.docs.discard(unwatched);
        }
        self.eng.docs.discard(claims);
        self.eng.outputs.pump();
        Ok(())
    }

    /// The number of open docs changed.
    fn docs_changed(&mut self) {
        self.eng.open_docs = self.docs.len();
        // A closed doc's primes are back in the pool; a new doc asks for its share at its
        // first priming pass (`balance_primes` makes the others follow, only if they must).
        let open: Vec<DocId> = self.docs.iter().map(|d| d.id).collect();
        self.eng.primes.retain(|d, _| open.contains(d));
        self.eng.loaded.retain(|d, _| open.contains(d));
        self.eng.primes_changed = true;
    }

    /// Saves of closed docs that finished: answered (and a failure logged).
    pub(super) fn poll_orphan_saves(&mut self) {
        if self.eng.docs.orphans.is_empty() {
            return;
        }
        for (save, result) in take_finished(&mut self.eng.docs.orphans) {
            match result {
                Ok(report) => {
                    // A Save As's copy and index, for a doc no longer open.
                    if let Some(prepared) = report.prepared {
                        self.eng.docs.discard(Box::new(prepared));
                    }
                    for (id, to) in &save.waiters {
                        reply(to, ok(*id, None));
                    }
                }
                Err(e) => {
                    self.eng.log_kind(
                        LogKind::Document,
                        LogLevel::Error,
                        format!("save failed: {e}"),
                    );
                    for (id, to) in &save.waiters {
                        fail(to, *id, persist_code(&e), e.to_string());
                    }
                }
            }
        }
    }
}

/// Takes the saves in `saves` that finished, leaving those still under way. A superseded save
/// is not returned: its waiters move to the newest save of the same file that holds at least
/// its edits, still waiting or finished in this same pass (so every answer is collected before
/// any is forwarded), and are failed only when there is none.
fn take_finished(
    saves: &mut Vec<PendingSave>,
) -> Vec<(PendingSave, Result<SaveReport, PersistError>)> {
    let mut finished = Vec::new();
    let mut superseded = Vec::new();
    for save in std::mem::take(saves) {
        let result = match save.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                saves.push(save);
                continue;
            }
            Err(TryRecvError::Disconnected) => Err(PersistError::WriterGone),
        };
        if matches!(result, Err(PersistError::Superseded)) {
            superseded.push(save);
        } else {
            finished.push((save, result));
        }
    }
    for mut old in superseded {
        let newer = saves
            .iter_mut()
            .chain(finished.iter_mut().map(|(p, _)| p))
            .filter(|p| p.revision >= old.revision && p.path == old.path)
            .max_by_key(|p| p.revision);
        match newer {
            Some(newer) => newer.waiters.append(&mut old.waiters),
            None => {
                for (id, to) in &old.waiters {
                    fail(to, *id, ErrorCode::Internal, "the save was superseded");
                }
            }
        }
    }
    finished
}

impl Doc {
    pub(super) fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// A workspace copied from a template and never saved: closing it untouched asks nothing, but
    /// its cues are in no file except its recovery file.
    pub(super) fn is_only_copy(&self) -> bool {
        self.file.from_template && self.show_path.is_none()
    }

    /// Its revision as the save writer compares it: the doc's own.
    fn doc_revision(&self) -> DocRevision {
        DocRevision {
            doc: self.id,
            revision: self.revision,
        }
    }
}

/// What the final recovery writes at shutdown came to ([`Control::shutdown`]), counted in docs
/// with unsaved changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalWrites {
    /// Their recovery file holds their last edit (written now, or by an earlier autosave).
    pub written: usize,
    /// The write failed, or there is nowhere to write (no app-support folder).
    pub failed: usize,
    /// Still being written when the wait ran out (a slow or hung disk). The writer thread goes
    /// on with it; the previous autosave, if any, is the newest copy on disk until it lands.
    pub unfinished: usize,
}

impl Control {
    /// Writes the recovery file of every doc with unsaved changes whose last edit no autosave
    /// holds yet, and waits for them (and for an autosave of the last edit already under way),
    /// in all at most `wait`. The writer discards autosaves still queued when it is dropped,
    /// so this must run before the docs go. A write that fails (a transient disk error) is
    /// tried once more while the wait lasts, since the previous autosave lacks the last edits.
    /// Each failure is logged; a doc whose file was not written in time is logged too, so the
    /// next start's recovery offer is not a surprise.
    ///
    /// An untouched copy of a template counts as unsaved when a signal ends the engine, since the
    /// app is still there and will ask for its windows again. After a quit (`quitting`) nobody
    /// will: its recovery file goes, which the writer does before it ends.
    pub(super) fn final_recovery_writes(&mut self, wait: Duration) -> FinalWrites {
        let quitting = self.eng.quitting;
        if quitting {
            self.each_doc(|cx| {
                if cx.doc.is_only_copy() && !cx.doc.is_dirty() {
                    cx.discard_own_autosave();
                }
            });
        }
        let mut counts = FinalWrites::default();
        // Doc index, name, the write's answer, whether it is the second try.
        let mut waiting: VecDeque<(usize, String, AutosaveRx, bool)> = VecDeque::new();
        let mut logs_early: Vec<String> = Vec::new();
        for (index, doc) in self.docs.iter_mut().enumerate() {
            if !doc.is_dirty() && (quitting || !doc.is_only_copy()) {
                continue;
            }
            let name = doc.model.ws().name.clone();
            let copy = doc.saved_workspace();
            let revision = doc.doc_revision();
            let file = &mut doc.file;
            let current = file.autosaved_revision == Some(doc.revision);
            match (file.autosave.take(), current) {
                (Some(rx), true) => waiting.push_back((index, name, rx, false)),
                (None, true) => counts.written += 1,
                (_, false) => match &self.eng.docs.writer {
                    Some(writer) => {
                        let rx = writer.autosave(
                            copy,
                            doc.show_path.clone(),
                            revision,
                            self.eng.config.clock.now_ms(),
                        );
                        file.autosaved_revision = Some(doc.revision);
                        waiting.push_back((index, name, rx, false));
                    }
                    None => {
                        counts.failed += 1;
                        logs_early.push(name);
                    }
                },
            }
        }
        // One show's write stuck on a slow volume must not hold up the others'.
        if let Some(writer) = &mut self.eng.docs.writer {
            writer.add_spare();
        }
        let deadline = Instant::now() + wait;
        let mut logs: Vec<(LogLevel, String)> = logs_early
            .into_iter()
            .map(|name| {
                (
                    LogLevel::Error,
                    format!(
                        "the unsaved changes of \"{name}\" are lost: no application-support folder to write a recovery file to"
                    ),
                )
            })
            .collect();
        while let Some((index, name, rx, retried)) = waiting.pop_front() {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                // `None`: a manual save of that revision or a later one made it durable.
                Ok(Ok(_)) => counts.written += 1,
                Ok(Err(e))
                    if !retried
                        && Instant::now() < deadline
                        && let (Some(writer), Some(doc)) =
                            (&self.eng.docs.writer, self.docs.get(index)) =>
                {
                    logs.push((
                        LogLevel::Warn,
                        format!(
                            "could not write the recovery file of \"{name}\" at shutdown: {e}; trying once more"
                        ),
                    ));
                    let rx = writer.autosave(
                        doc.saved_workspace(),
                        doc.show_path.clone(),
                        doc.doc_revision(),
                        self.eng.config.clock.now_ms(),
                    );
                    waiting.push_back((index, name, rx, true));
                }
                Ok(Err(e)) => {
                    counts.failed += 1;
                    logs.push((
                        LogLevel::Error,
                        format!("could not write the recovery file of \"{name}\" at shutdown: {e}"),
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    counts.failed += 1;
                    logs.push((
                        LogLevel::Error,
                        format!(
                            "could not write the recovery file of \"{name}\" at shutdown: {}",
                            PersistError::WriterGone
                        ),
                    ));
                }
                Err(RecvTimeoutError::Timeout) => {
                    counts.unfinished += 1;
                    logs.push((
                        LogLevel::Error,
                        format!(
                            "the recovery file of \"{name}\" was still being written when the \
                             engine stopped (slow or hung disk); its latest edits may be lost"
                        ),
                    ));
                }
            }
        }
        if counts.failed == 0 && counts.unfinished == 0 && counts.written > 0 {
            logs.push((
                LogLevel::Info,
                format!(
                    "shutdown: recovery files hold the unsaved changes of {} workspace(s)",
                    counts.written
                ),
            ));
        }
        for (level, message) in logs {
            self.eng.log(level, message);
        }
        counts
    }
}

impl Control {
    /// Answers the document workers have posted so far (tests wait for one to be in the inbox).
    pub fn doc_answers_posted(&self) -> u64 {
        self.eng.docs.answered.load(Ordering::SeqCst)
    }

    /// Templates threads abandoned on a stalled volume that have not ended yet.
    pub fn stuck_templates(&self) -> usize {
        self.eng.templates.stuck_threads()
    }

    /// A template change knows its files and waits for a save or an open to know theirs.
    pub fn template_awaits_holders(&self) -> bool {
        self.eng.templates.awaits_holders()
    }

    /// Template requests waiting or under way.
    pub fn docs_busy_templates(&self) -> usize {
        self.eng.templates.busy()
    }

    /// Document workers abandoned in a stalled read that have not returned yet.
    pub fn stuck_doc_workers(&self) -> usize {
        self.eng.docs.stuck.load(Ordering::SeqCst)
    }

    /// Copies of media into show folders running or waiting.
    pub fn copies_busy(&self) -> usize {
        self.eng.copies.busy()
    }

    /// Copy threads given up on (stuck on a volume) that have not returned.
    pub fn copies_stuck(&self) -> usize {
        self.eng.copies.stuck()
    }

    /// Requests, saves and autosaves still being worked on, the engine's and every doc's.
    pub fn docs_busy(&self) -> usize {
        self.eng.docs.busy()
            + self.eng.templates.busy()
            + self.docs.iter().map(|d| d.file.busy()).sum::<usize>()
    }

    /// The show file the first doc's workspace is saved to, if it has one.
    pub fn show_path(&self) -> Option<&Path> {
        self.docs.first().and_then(|d| d.show_path.as_deref())
    }

    /// Whether the first doc has unsaved edits.
    pub fn is_unsaved(&self) -> bool {
        self.docs.first().is_some_and(Doc::is_dirty)
    }

    /// The first doc's runtime sequence.
    pub fn runtime_seq(&self) -> u64 {
        self.docs.first().map_or(0, |d| d.runtime_seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::memo_show;

    /// A workspace copy made for the snapshot before the model was edited is not sent: the
    /// snapshot holds the model as it is now.
    #[test]
    fn a_stale_prebuilt_snapshot_workspace_is_not_sent() {
        let mut s = memo_show();
        let mut stale = s.control().workspace().clone();
        stale.name = "made before an edit".into();
        s.take_outbound();
        let c = s.control_mut();
        let at = c.docs[0].model.edits() + 1;
        c.first_cx().resend_snapshot_with(Some((at, stale)));
        let sent = s.take_outbound();
        let snap = sent
            .iter()
            .find_map(|m| match m {
                ServerMessage::Snapshot { snapshot } => Some(snapshot),
                _ => None,
            })
            .expect("a snapshot");
        assert_eq!(snap.workspace, *s.control().workspace());
        assert_ne!(snap.workspace.name, "made before an edit");
    }

    /// A relink result lists whole cues until their paths reach the byte cap, and says it
    /// stopped: a folder of many same-named files cannot make a reply bigger than a frame.
    #[test]
    fn a_relink_list_stops_at_its_byte_cap_and_says_so() {
        let path = |n: u128| MediaRef::new(format!("/{n:0>4095}"));
        let cue = |n: u128| CueId(uuid::Uuid::from_u128(n));
        let per_cue = 8;
        let fit = MAX_RELINK_LIST_BYTES / (4096 * per_cue);
        let matches: Vec<Relink> = (0..per_cue as u128)
            .map(|n| Relink {
                cue: cue(n),
                new: path(n),
            })
            .collect();
        let ambiguous: Vec<AmbiguousRelink> = (0..fit as u128 + 5)
            .map(|n| AmbiguousRelink {
                cue: cue(1000 + n),
                candidates: (0..per_cue as u128).map(path).collect(),
            })
            .collect();
        let listed = list_relinks(&matches, &ambiguous);
        assert!(listed.capped);
        assert_eq!(listed.matches.len(), per_cue);
        // The matches took one cue's worth of the budget.
        assert_eq!(listed.ambiguous.len(), fit - 1);
        assert!(
            listed
                .ambiguous
                .iter()
                .all(|a| a.candidates.len() == per_cue)
        );
        let small = list_relinks(&matches, &ambiguous[..2]);
        assert!(!small.capped);
        assert_eq!((small.matches.len(), small.ambiguous.len()), (per_cue, 2));
    }

    /// A walk that finishes as its timeout passes is counted stuck by exactly one side, and
    /// taken back by its thread when the stall check won: both orders leave the count at zero.
    #[test]
    fn a_walk_finishing_at_its_timeout_never_leaves_the_stuck_count_up() {
        let stuck = AtomicUsize::new(0);
        // The walk finishes first: the stall check finds it done and counts nothing.
        let flags = WalkFlags::default();
        flags.finish(&stuck);
        assert!(!flags.abandon(&stuck));
        assert_eq!(stuck.load(Ordering::SeqCst), 0);
        // The stall check gives up first: counted stuck until the thread returns.
        let flags = WalkFlags::default();
        assert!(flags.abandon(&stuck));
        assert_eq!(stuck.load(Ordering::SeqCst), 1);
        flags.finish(&stuck);
        assert_eq!(stuck.load(Ordering::SeqCst), 0);
    }

    /// The seed is injected, so a new workspace's passcode is the same for the same seed.
    #[test]
    fn a_new_workspace_gets_the_default_access_from_the_seed() {
        let make = |seed| {
            new_workspace(
                WorkspaceId(uuid::Uuid::from_u128(1)),
                CueListId(uuid::Uuid::from_u128(2)),
                PatchId(uuid::Uuid::from_u128(3)),
                openlab_core::NetworkPatchId(uuid::Uuid::from_u128(4)),
                seed,
            )
        };
        let access = make(4821).settings.osc_access;
        assert_eq!(access, openlab_core::OscAccess::new_workspace(4821));
        assert_eq!(access.passcodes[0].passcode, "4821");
        assert_eq!(make(4821), make(4821));
        assert_ne!(make(1), make(2));
    }

    /// A superseded save whose newer save finished in the same pass is answered by it, whichever
    /// order the two are listed in (closed docs' saves used to fail it as "superseded").
    #[test]
    fn a_superseded_save_is_answered_by_a_newer_one_finished_in_the_same_pass() {
        for newer_first in [false, true] {
            let (to, mut replies) = super::super::inbox::reply_channel();
            let save = |revision, result: Result<SaveReport, PersistError>| {
                let (tx, rx) = std::sync::mpsc::channel();
                tx.send(result).unwrap();
                PendingSave {
                    key: Key::default(),
                    rx,
                    revision,
                    show_mode: false,
                    path: PathBuf::from("/s.openlab"),
                    moved: None,
                    waiters: vec![(RequestId(revision), to.clone())],
                }
            };
            let old = save(1, Err(PersistError::Superseded));
            let new = save(2, Ok(SaveReport::default()));
            let mut saves = if newer_first {
                vec![new, old]
            } else {
                vec![old, new]
            };
            let finished = take_finished(&mut saves);
            assert!(saves.is_empty());
            assert_eq!(finished.len(), 1);
            let (newer, result) = &finished[0];
            assert!(result.is_ok());
            let ids: Vec<_> = newer.waiters.iter().map(|(id, _)| id.0).collect();
            assert_eq!(ids, [2, 1]);
            assert!(replies.try_recv().is_err(), "nothing failed");
        }
    }
}
