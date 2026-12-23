// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace templates: listing, saving, renaming, deleting and choosing the default, on a
//! thread of their own, one at a time, so none of them holds up a document read. Reading a
//! template for a new workspace is the document worker's job (`docs.rs`); it uses
//! [`load_template`] too.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use openlab_core::protocol::{
    ErrorCode, LogLevel, RequestId, ResultData, TemplateEntry, TemplateList,
};
use openlab_core::{
    Command, LoadedShow, MediaRef, PathStyle, Relink, Workspace, WorkspaceId, check_template_name,
    is_absolute, media_of_cues, portable_ref, relink_command, save_show, template_key,
};

use super::docs::{MAX_STUCK_WORKERS, load_show_text, random_id, read_show_text, reply_data};
use super::inbox::reply;
use super::{Control, DocId, Inbox, ReplyTx, fail, ok};
use crate::persist::{
    AppDirs, Holder, Holdings, Key, PersistError, Template, file_key, find_template, lexical_key,
    list_templates, media_path, rename_template, template_path, write_template,
};

/// Templates a listing answers with.
const MAX_LISTED: usize = 200;
/// Requests that may wait behind the one being carried out.
const MAX_WAITING: usize = 16;

// Where a request stands between its thread and the control loop: whichever moves it on first
// decides whether a file may change.
const WANTED: u8 = 0;
const CHANGING: u8 = 1;
const FINISHED: u8 = 2;
const GIVEN_UP: u8 = 3;

pub(super) type Failure = (ErrorCode, String);

/// Reads template file `path` for a listing or a new workspace. Only a regular file is opened:
/// a link could name anything outside the folder.
pub(super) fn load_template(path: &Path) -> Result<LoadedShow, Failure> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        let code = match e.kind() {
            io::ErrorKind::NotFound => ErrorCode::NotFound,
            _ => ErrorCode::Io,
        };
        (code, format!("{}: {e}", path.display()))
    })?;
    if !meta.is_file() {
        return Err((
            ErrorCode::Io,
            format!("{} is a link or not a regular file", path.display()),
        ));
    }
    load_show_text(path, &read_show_text(path)?)
}

/// The template called `name` (checked) in `folder`.
pub(super) fn existing(folder: &Path, name: &str) -> Result<Template, Failure> {
    find_template(folder, name)
        .map_err(|e| (ErrorCode::Io, format!("{}: {e}", folder.display())))?
        .ok_or_else(|| {
            (
                ErrorCode::NotFound,
                format!("there is no template called {name}"),
            )
        })
}

/// What names the file a change is about to touch: a link is renamed or deleted itself,
/// whatever it points at.
fn own_key(path: &Path) -> String {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        lexical_key(path)
    } else {
        file_key(path)
    }
}

/// Refuses to change a file that is held.
fn unheld(path: &Path, held: &Holdings) -> Result<(), Failure> {
    match held.holder(path, &own_key(path)) {
        Some(by) => Err((
            ErrorCode::AlreadyOpen,
            format!("{} {}", path.display(), by.why()),
        )),
        None => Ok(()),
    }
}

fn persist_failure(e: PersistError) -> Failure {
    let code = match &e {
        PersistError::Io { source, .. } if source.kind() == io::ErrorKind::AlreadyExists => {
            ErrorCode::AlreadyExists
        }
        _ => ErrorCode::Io,
    };
    (code, e.to_string())
}

/// Spells every relative media reference of `ws` (cue files and stage masks) out in full from
/// its show folder, so a copy kept anywhere names the same files. A never-saved workspace has no
/// folder, and its relative references name no file.
fn absolute_media(ws: &mut Workspace, show_dir: Option<&Path>) -> Result<(), String> {
    let Some(show_dir) = show_dir else {
        return Ok(());
    };
    let full = |media: &MediaRef| -> Option<Result<MediaRef, String>> {
        if is_absolute(media.as_str()) {
            return None;
        }
        let file = media_path(media, Some(show_dir))?;
        Some(match file.to_str() {
            Some(text) => Ok(portable_ref(text, None, PathStyle::host())),
            None => Err("the workspace's folder has a name that cannot be stored".to_owned()),
        })
    };
    let mut relinks = Vec::new();
    for (cue, media) in media_of_cues(ws) {
        if let Some(new) = full(&media) {
            relinks.push(Relink { cue, new: new? });
        }
    }
    let mut masks = Vec::new();
    for stage in &ws.stages {
        if let Some(new) = stage.mask.as_ref().and_then(full) {
            masks.push(Command::SetStageProperty {
                id: stage.id,
                property: openlab_core::StageProperty::Mask { value: Some(new?) },
            });
        }
    }
    if relinks.is_empty() && masks.is_empty() {
        return Ok(());
    }
    let mut command = relink_command(ws, &relinks);
    if let Command::Transaction { commands } = &mut command {
        commands.extend(masks);
    }
    ws.apply(command).map(|_| ()).map_err(|e| e.to_string())
}

/// What `save_template` took from the workspace when it was asked.
pub(super) struct SaveFrom {
    pub(super) workspace: Box<Workspace>,
    pub(super) show_dir: Option<PathBuf>,
}

pub(super) enum Job {
    List,
    Save {
        name: String,
        replace: bool,
        from: SaveFrom,
    },
    Rename {
        name: String,
        new_name: String,
    },
    Delete {
        name: String,
    },
    /// Whether `name` can be the default (`None`, blank, always can).
    SetDefault {
        name: Option<String>,
    },
}

impl Job {
    /// The templates whose files it changes.
    fn at(&self) -> Vec<String> {
        match self {
            Self::Save { name, .. } | Self::Delete { name } => vec![name.clone()],
            Self::Rename { name, new_name } => vec![name.clone(), new_name.clone()],
            Self::List | Self::SetDefault { .. } => Vec::new(),
        }
    }

    /// Whether it changes a template file.
    fn changes(&self) -> bool {
        !self.at().is_empty()
    }
}

pub(super) enum Done {
    /// Not the end: a change has said which files it is at, and waits to be told who holds
    /// files before it touches them.
    Resolved,
    Listed {
        templates: Vec<TemplateEntry>,
        warning: Option<String>,
    },
    /// The workspace `from` was written as a template with the id `to`.
    Saved {
        from: WorkspaceId,
        to: WorkspaceId,
    },
    Renamed {
        from: String,
        to: String,
    },
    Deleted {
        name: String,
    },
    DefaultChecked {
        name: Option<String>,
    },
}

pub struct TemplateAnswer {
    ticket: u64,
    result: Result<Done, Failure>,
}

impl std::fmt::Debug for TemplateAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TemplateAnswer")
            .field("ticket", &self.ticket)
            .finish_non_exhaustive()
    }
}

fn list(folder: &Path) -> Done {
    let (mut found, mut more) = match list_templates(folder) {
        Ok(found) => found,
        Err(e) => {
            return Done::Listed {
                templates: Vec::new(),
                warning: Some(format!("the templates cannot be listed: {e}")),
            };
        }
    };
    more |= found.len() > MAX_LISTED;
    found.truncate(MAX_LISTED);
    Done::Listed {
        templates: found
            .into_iter()
            .map(|t| TemplateEntry {
                valid: load_template(&t.path).is_ok(),
                name: t.name,
            })
            .collect(),
        warning: more.then(|| format!("only {MAX_LISTED} templates are listed")),
    }
}

fn save(
    folder: &Path,
    name: &str,
    replace: bool,
    from: SaveFrom,
    claimed: &Holdings,
    fault: bool,
    commit: &dyn Fn() -> bool,
) -> Result<Done, Failure> {
    fs::create_dir_all(folder)
        .map_err(|e| (ErrorCode::Io, format!("{}: {e}", folder.display())))?;
    let old = find_template(folder, name)
        .map_err(|e| (ErrorCode::Io, format!("{}: {e}", folder.display())))?;
    let target = old
        .as_ref()
        .map_or_else(|| template_path(folder, name), |t| t.path.clone());
    unheld(&target, claimed)?;
    if let Some(old) = &old {
        if !replace {
            return Err((
                ErrorCode::AlreadyExists,
                format!("there is a template called {} already", old.name),
            ));
        }
        if !fs::symlink_metadata(&old.path).is_ok_and(|m| m.is_file()) {
            return Err((
                ErrorCode::Io,
                format!("{} is a link or not a regular file", old.path.display()),
            ));
        }
    }
    let mut workspace = *from.workspace;
    let source = workspace.id;
    absolute_media(&mut workspace, from.show_dir.as_deref())
        .map_err(|e| (ErrorCode::CommandRefused, e))?;
    workspace.id = WorkspaceId(random_id());
    workspace.show_mode = false;
    let text = save_show(&workspace).map_err(|e| (ErrorCode::CommandRefused, e.to_string()))?;
    write_template(folder, name, old.as_ref(), text.as_bytes(), fault, commit)
        .map_err(persist_failure)?;
    Ok(Done::Saved {
        from: source,
        to: workspace.id,
    })
}

/// `commit` is asked immediately before a file is changed: `false` when the request has been
/// answered already, and then nothing is changed.
fn run(
    folder: &Path,
    job: Job,
    claimed: &Holdings,
    fault: bool,
    commit: &dyn Fn() -> bool,
) -> Result<Done, Failure> {
    let given_up = || (ErrorCode::Io, "the request was given up".to_owned());
    let io_failure = |e: io::Error| {
        let code = match e.kind() {
            io::ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
            _ => ErrorCode::Io,
        };
        (code, format!("the template could not be changed: {e}"))
    };
    match job {
        Job::List => Ok(list(folder)),
        Job::Save {
            name,
            replace,
            from,
        } => save(folder, &name, replace, from, claimed, fault, commit),
        Job::Rename { name, new_name } => {
            let old = existing(folder, &name)?;
            unheld(&old.path, claimed)?;
            unheld(&template_path(folder, &new_name), claimed)?;
            let taken = find_template(folder, &new_name).map_err(io_failure)?;
            if taken.is_some_and(|t| t.path != old.path) {
                return Err((
                    ErrorCode::AlreadyExists,
                    format!("there is a template called {new_name} already"),
                ));
            }
            if !commit() {
                return Err(given_up());
            }
            rename_template(folder, &old, &new_name).map_err(io_failure)?;
            Ok(Done::Renamed {
                from: old.name,
                to: new_name,
            })
        }
        Job::Delete { name } => {
            let old = existing(folder, &name)?;
            unheld(&old.path, claimed)?;
            if !commit() {
                return Err(given_up());
            }
            fs::remove_file(&old.path).map_err(io_failure)?;
            Ok(Done::Deleted { name: old.name })
        }
        Job::SetDefault { name } => {
            let name = match name {
                Some(name) => {
                    let found = existing(folder, &name)?;
                    load_template(&found.path)?;
                    Some(found.name)
                }
                None => None,
            };
            Ok(Done::DefaultChecked { name })
        }
    }
}

/// The templates a change is at, by name, each with its file's key once the thread has it.
type Targets = Vec<(String, Key)>;

/// What a change that has resolved its files is told.
type Go = Result<Holdings, Failure>;

struct Order {
    ticket: u64,
    folder: PathBuf,
    job: Job,
    /// For a change: who holds files, or why it is not to be made.
    go: Option<Receiver<Go>>,
    /// The keys of the templates it changes, for the thread to fill in.
    at: Targets,
    fault: bool,
    state: Arc<AtomicU8>,
}

struct Waiting {
    job: Job,
    id: RequestId,
    reply: ReplyTx,
}

struct Running {
    ticket: u64,
    id: RequestId,
    reply: ReplyTx,
    started: Instant,
    /// The templates it saves over, renames or deletes.
    at: Targets,
    changes: bool,
    state: Arc<AtomicU8>,
    /// Until the change is told to go ahead.
    go: Option<Sender<Go>>,
    /// The thread has said which files it is at.
    resolved: bool,
}

/// Abandoned threads still stuck on a volume.
#[derive(Default)]
struct Stuck {
    all: AtomicUsize,
    /// Those that were to change a file: while there is one, no other change starts.
    changes: AtomicUsize,
}

impl Stuck {
    fn add(&self, changes: bool) {
        self.all.fetch_add(1, Ordering::SeqCst);
        if changes {
            self.changes.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn remove(&self, changes: bool) {
        self.all.fetch_sub(1, Ordering::SeqCst);
        if changes {
            self.changes.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// The templates thread and what waits for it.
#[derive(Default)]
pub(super) struct Templates {
    thread: Option<Sender<Order>>,
    waiting: VecDeque<Waiting>,
    running: Option<Running>,
    /// Requests answered while inside a change: the files may still change.
    stalled: Vec<(Arc<AtomicU8>, Targets)>,
    ticket: u64,
    stuck: Arc<Stuck>,
}

impl Templates {
    /// Abandoned threads not yet ended (tests wait on it).
    pub(super) fn stuck_threads(&self) -> usize {
        self.stuck.all.load(Ordering::SeqCst)
    }

    /// A change that has not been told to go ahead: it will still see who holds files.
    pub(super) fn not_gone_ahead(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.go.is_some())
    }

    pub(super) fn awaits_holders(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.resolved && r.go.is_some())
    }

    pub(super) fn busy(&self) -> usize {
        self.waiting.len() + usize::from(self.running.is_some())
    }
}

/// Stands in for the thread's last words if a request panics it: the request is answered,
/// or its count taken back, so nothing stays held or stuck.
struct Unwound {
    ticket: u64,
    changes: bool,
    state: Arc<AtomicU8>,
    stuck: Arc<Stuck>,
    inbox: Sender<Inbox>,
    armed: bool,
}

impl Drop for Unwound {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.state.swap(FINISHED, Ordering::SeqCst) == GIVEN_UP {
            self.stuck.remove(self.changes);
        } else {
            let _ = self.inbox.send(Inbox::Template(TemplateAnswer {
                ticket: self.ticket,
                result: Err((
                    ErrorCode::Internal,
                    "the template request failed".to_owned(),
                )),
            }));
        }
    }
}

fn spawn(
    inbox: Sender<Inbox>,
    hook: Option<super::DocHook>,
    change_hook: Option<super::DocHook>,
    stuck: Arc<Stuck>,
) -> io::Result<Sender<Order>> {
    let (tx, rx) = crossbeam_channel::unbounded::<Order>();
    std::thread::Builder::new()
        .name("openlab-templates".into())
        .spawn(move || {
            while let Ok(order) = rx.recv() {
                if let Some(hook) = &hook {
                    (hook.0)();
                }
                // Before anything changes: others compare with these, and ask no disk for
                // them.
                for (name, key) in &order.at {
                    let _ = key.set(own_key(&template_path(&order.folder, name)));
                }
                let changes = order.job.changes();
                let mut guard = Unwound {
                    ticket: order.ticket,
                    changes,
                    state: Arc::clone(&order.state),
                    stuck: Arc::clone(&stuck),
                    inbox: inbox.clone(),
                    armed: true,
                };
                let commit = || {
                    let wanted = order
                        .state
                        .compare_exchange(WANTED, CHANGING, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok();
                    if wanted && let Some(hook) = &change_hook {
                        (hook.0)();
                    }
                    wanted
                };
                // A save or an open that began before these keys were said could not see the
                // change: the control loop looks for them once it has them.
                let held = match &order.go {
                    Some(go) => {
                        let _ = inbox.send(Inbox::Template(TemplateAnswer {
                            ticket: order.ticket,
                            result: Ok(Done::Resolved),
                        }));
                        go.recv()
                            .unwrap_or_else(|_| Err((ErrorCode::Io, "given up".to_owned())))
                    }
                    None => Ok(Holdings::default()),
                };
                let result = held
                    .and_then(|held| run(&order.folder, order.job, &held, order.fault, &commit));
                guard.armed = false;
                // Before the answer goes: the control loop then leaves the request to it.
                let given_up = order.state.swap(FINISHED, Ordering::SeqCst) == GIVEN_UP;
                let sent = inbox.send(Inbox::Template(TemplateAnswer {
                    ticket: order.ticket,
                    result,
                }));
                if given_up {
                    stuck.remove(changes);
                    break;
                }
                if sent.is_err() {
                    break;
                }
            }
        })?;
    Ok(tx)
}

impl Control {
    /// The Templates folder; `None` without an application folder.
    pub(super) fn templates_folder(&self) -> Option<PathBuf> {
        self.eng
            .config
            .app_dirs
            .as_ref()
            .map(AppDirs::templates_dir)
    }

    /// The files a change under way is at: until it is answered, and longer for one that
    /// stalled inside the change, until its thread ends.
    pub(super) fn templates_changing(&self) -> Vec<(PathBuf, Key)> {
        let templates = &self.eng.templates;
        let running = templates.running.iter().flat_map(|r| &r.at);
        let stalled = templates
            .stalled
            .iter()
            .filter(|(state, _)| state.load(Ordering::SeqCst) != FINISHED)
            .flat_map(|(_, at)| at);
        self.templates_folder()
            .map(|folder| {
                running
                    .chain(stalled)
                    .map(|(name, key)| (template_path(&folder, name), Key::clone(key)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The name check every request that takes a template name makes; answers a refusal.
    pub(super) fn template_name(name: &str, id: RequestId, to: &ReplyTx) -> Option<String> {
        check_template_name(name)
            .map_err(|why| fail(to, id, ErrorCode::BadRequest, why))
            .ok()
    }

    pub(super) fn list_template_request(&mut self, id: RequestId, to: &ReplyTx) {
        self.queue_template(Job::List, id, to);
    }

    pub(super) fn save_template(
        &mut self,
        doc: DocId,
        name: &str,
        replace: bool,
        id: RequestId,
        to: &ReplyTx,
    ) {
        let Some(name) = Self::template_name(name, id, to) else {
            return;
        };
        let Some(doc) = self.docs.iter().find(|d| d.id == doc) else {
            return;
        };
        let from = SaveFrom {
            workspace: Box::new(doc.model.ws().clone()),
            show_dir: doc
                .show_path
                .as_ref()
                .and_then(|p| p.parent())
                .map(Path::to_path_buf),
        };
        self.queue_template(
            Job::Save {
                name,
                replace,
                from,
            },
            id,
            to,
        );
    }

    pub(super) fn rename_template_request(
        &mut self,
        name: &str,
        new_name: &str,
        id: RequestId,
        to: &ReplyTx,
    ) {
        if let Some(name) = Self::template_name(name, id, to)
            && let Some(new_name) = Self::template_name(new_name, id, to)
        {
            self.queue_template(Job::Rename { name, new_name }, id, to);
        }
    }

    pub(super) fn delete_template(&mut self, name: &str, id: RequestId, to: &ReplyTx) {
        if let Some(name) = Self::template_name(name, id, to) {
            self.queue_template(Job::Delete { name }, id, to);
        }
    }

    pub(super) fn set_default_template(&mut self, name: Option<&str>, id: RequestId, to: &ReplyTx) {
        let name = match name {
            Some(name) => match Self::template_name(name, id, to) {
                Some(name) => Some(name),
                None => return,
            },
            None => None,
        };
        self.queue_template(Job::SetDefault { name }, id, to);
    }

    fn queue_template(&mut self, job: Job, id: RequestId, to: &ReplyTx) {
        if self.eng.templates.stuck.all.load(Ordering::SeqCst) >= MAX_STUCK_WORKERS {
            fail(
                to,
                id,
                ErrorCode::Io,
                "the templates folder is stuck: its volume has stopped answering",
            );
        } else if self.eng.templates.waiting.len() >= MAX_WAITING {
            fail(
                to,
                id,
                ErrorCode::CommandRefused,
                "too many template requests are waiting",
            );
        } else {
            self.eng.templates.waiting.push_back(Waiting {
                job,
                id,
                reply: to.clone(),
            });
            self.next_template();
        }
    }

    /// Hands the oldest waiting request to the thread, if it is free.
    fn next_template(&mut self) {
        while self.eng.templates.running.is_none() {
            let Some(Waiting { job, id, reply: to }) = self.eng.templates.waiting.pop_front()
            else {
                return;
            };
            let changes = job.changes();
            if changes && self.eng.templates.stuck.changes.load(Ordering::SeqCst) > 0 {
                fail(
                    &to,
                    id,
                    ErrorCode::Io,
                    "an earlier template change is still waiting for its volume: nothing was \
                     changed",
                );
                continue;
            }
            let Some(folder) = self.templates_folder() else {
                if matches!(job, Job::List) {
                    let none = Done::Listed {
                        templates: Vec::new(),
                        warning: Some("there is no application folder".to_owned()),
                    };
                    self.template_done(none, Some((id, &to)));
                } else {
                    fail(&to, id, ErrorCode::Io, "there is no application folder");
                }
                continue;
            };
            let (go, told) = if job.changes() {
                let (go, told) = crossbeam_channel::bounded(1);
                (Some(go), Some(told))
            } else {
                (None, None)
            };
            let at: Targets = job
                .at()
                .into_iter()
                .map(|name| (name, Key::default()))
                .collect();
            #[cfg(any(test, feature = "test-support"))]
            let fault = self
                .eng
                .config
                .template_write_fault
                .as_ref()
                .is_some_and(|f| f.load(Ordering::SeqCst));
            #[cfg(not(any(test, feature = "test-support")))]
            let fault = false;
            let state = Arc::new(AtomicU8::new(WANTED));
            let templates = &mut self.eng.templates;
            templates.ticket += 1;
            let order = Order {
                ticket: templates.ticket,
                folder,
                job,
                go: told,
                at: at.clone(),
                fault,
                state: Arc::clone(&state),
            };
            if templates.thread.is_none() {
                templates.thread = spawn(
                    self.eng.inbox.clone(),
                    self.eng.config.template_hook.clone(),
                    self.eng.config.template_change_hook.clone(),
                    Arc::clone(&templates.stuck),
                )
                .ok();
            }
            if templates
                .thread
                .as_ref()
                .is_some_and(|t| t.send(order).is_ok())
            {
                templates.running = Some(Running {
                    ticket: templates.ticket,
                    id,
                    reply: to,
                    started: self.eng.config.stall_clock.now(),
                    at,
                    changes,
                    state,
                    go,
                    resolved: false,
                });
            } else {
                templates.thread = None;
                fail(
                    &to,
                    id,
                    ErrorCode::Internal,
                    "the templates thread has stopped",
                );
            }
        }
    }

    /// Tells a change that has its keys to go ahead, once every save and open under way has
    /// its own: what it then holds against them, and they against it, is by file.
    fn start_template_change(&mut self) {
        let waiting = |r: &Running| r.resolved && r.go.is_some();
        if !self.eng.templates.running.as_ref().is_some_and(waiting) {
            return;
        }
        let held = self.holdings(None).without(Holder::TemplateChange);
        if held.unresolved() {
            return;
        }
        if let Some(go) = self
            .eng
            .templates
            .running
            .as_mut()
            .and_then(|r| r.go.take())
        {
            let _ = go.send(Ok(held));
        }
    }

    pub(super) fn template_answer(&mut self, answer: TemplateAnswer) {
        if let Ok(Done::Resolved) = answer.result {
            if let Some(running) = &mut self.eng.templates.running
                && running.ticket == answer.ticket
            {
                running.resolved = true;
            }
            self.start_template_change();
            return;
        }
        let running = self
            .eng
            .templates
            .running
            .take_if(|r| r.ticket == answer.ticket);
        // Only a panic answers so: that thread is gone.
        if running.is_some() && matches!(answer.result, Err((ErrorCode::Internal, _))) {
            self.eng.templates.thread = None;
        }
        match (answer.result, running) {
            (Ok(done), Some(r)) => self.template_done(done, Some((r.id, &r.reply))),
            // Answered `io` already, but what it did to the files stands.
            (Ok(done), None) => self.template_done(done, None),
            (Err((code, message)), Some(r)) => fail(&r.reply, r.id, code, message),
            (Err(_), None) => {}
        }
        self.next_template();
    }

    /// Applies what the thread did to this machine's settings and answers `to` (`None`: the
    /// request was answered when it stalled).
    fn template_done(&mut self, done: Done, to: Option<(RequestId, &ReplyTx)>) {
        let default = self.eng.config.machine.default_template.clone();
        let is_default = |name: &str| {
            default
                .as_deref()
                .is_some_and(|d| template_key(d) == template_key(name))
        };
        let mut new_default = None;
        match done {
            Done::Resolved => return,
            Done::Listed { templates, warning } => {
                let default = default.map(|d| {
                    let key = template_key(&d);
                    templates
                        .iter()
                        .find(|t| template_key(&t.name) == key)
                        .map_or(d, |t| t.name.clone())
                });
                let folder = self
                    .templates_folder()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if let Some((id, to)) = to {
                    reply_data(
                        to,
                        id,
                        ResultData::Templates(Box::new(TemplateList {
                            templates,
                            default,
                            folder,
                            warning,
                        })),
                    );
                }
                return;
            }
            Done::Saved { from, to: template } => {
                if !self.eng.config.machine.copy_workspace(from, template) {
                    self.eng.log(
                        LogLevel::Warn,
                        "this machine keeps settings for too many workspaces: the template \
                         has none of its own"
                            .to_owned(),
                    );
                }
                self.eng.save_machine();
                self.eng
                    .log(LogLevel::Info, "workspace template saved".to_owned());
            }
            Done::Renamed { from, to: name } => {
                if is_default(&from) {
                    new_default = Some(Some(name));
                }
            }
            Done::Deleted { name } => {
                if is_default(&name) {
                    new_default = Some(None);
                }
            }
            Done::DefaultChecked { name } => {
                // Too late: the request said it failed.
                if to.is_none() {
                    return;
                }
                if let Err(e) = self.eng.require_saveable() {
                    if let Some((id, to)) = to {
                        fail(to, id, e.code, e.message);
                    }
                    return;
                }
                new_default = Some(name);
            }
        }
        if let Some(name) = new_default {
            // Checked already: every name here passed the name check.
            if self
                .eng
                .config
                .machine
                .set_default_template(name.as_deref())
                .is_ok()
            {
                self.eng.save_machine();
            }
        }
        if let Some((id, to)) = to {
            reply(to, ok(id, None));
        }
    }

    /// A template request unfinished after the read timeout answers `io`, and its thread is
    /// left to the volume it waits on.
    pub(super) fn check_stalled_template(&mut self) {
        self.start_template_change();
        let now = self.eng.config.stall_clock.now();
        let timeout = self.eng.config.doc_timeout;
        let late = |r: &Running| now.saturating_duration_since(r.started) >= timeout;
        // One waiting for a save or an open is refused: its thread is well.
        if let Some(running) = &mut self.eng.templates.running
            && late(running)
            && running.resolved
            && let Some(go) = running.go.take()
        {
            let _ = go.send(Err((
                ErrorCode::CommandRefused,
                "a workspace is still being saved or opened: nothing was changed; try again"
                    .to_owned(),
            )));
            running.started = now;
            return;
        }
        let Some(running) = self.eng.templates.running.take_if(|r| late(r)) else {
            return;
        };
        // Counted before the state moves, so the thread's take-back never comes first.
        let changes = running.changes;
        self.eng.templates.stuck.add(changes);
        // The thread only moves forward (wanted, changing, finished), so trying in that order
        // misses neither.
        let give_up = |from| {
            running
                .state
                .compare_exchange(from, GIVEN_UP, Ordering::SeqCst, Ordering::SeqCst)
        };
        let was = give_up(WANTED).or_else(|_| give_up(CHANGING));
        let Ok(was) = was else {
            // It finished this instant: its answer is in the inbox.
            self.eng.templates.stuck.remove(changes);
            self.eng.templates.running = Some(running);
            return;
        };
        let why = if was == CHANGING {
            "the templates folder stopped answering while a template was being changed: whether \
             it was changed is not known"
        } else if changes {
            "the templates folder did not answer in time: nothing was changed"
        } else {
            "the templates folder did not answer in time"
        };
        let templates = &mut self.eng.templates;
        templates.thread = None;
        templates
            .stalled
            .retain(|(state, _)| state.load(Ordering::SeqCst) != FINISHED);
        if was == CHANGING {
            templates.stalled.push((running.state, running.at));
        }
        fail(&running.reply, running.id, ErrorCode::Io, why);
        self.eng.log(
            LogLevel::Error,
            "a template request stalled; its thread was abandoned".to_owned(),
        );
        self.next_template();
    }
}
