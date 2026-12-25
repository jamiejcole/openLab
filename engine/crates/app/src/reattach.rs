// SPDX-License-Identifier: GPL-3.0-or-later

//! Taking the open workspaces up again in a new engine run: each window's show is opened there,
//! from its autosave when it had unsaved changes, and the window is bound to it.

use std::collections::{HashSet, VecDeque};

use openlab_core::WorkspaceId;
use openlab_core::protocol::{
    DocId, ErrorCode, RecoveryChoice, RecoveryEntryInfo, Request, ResultData, WorkspaceInfo,
};

use crate::client::{Answer, Call, Client, ClientEvent, Doc, DocKey, Failure};
use crate::strings;

/// How it went, by workspace name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reattached {
    /// Could not be opened again (its window is closed), and why.
    pub failed: Vec<(String, String)>,
    /// Opened from its autosave: the last moments of editing may be missing.
    pub restored: Vec<String>,
    /// Opened from its file: it had unsaved changes and no autosave of them.
    pub edits_lost: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    File,
    Autosave,
    FileEditsLost,
}

enum Step {
    Next,
    /// `open` without a choice.
    Open(Call),
    /// Opening from what `source` says.
    Bind(Call, Source),
    /// `scan_recovery`, for a workspace never saved.
    Scan(Call),
}

/// What is opened again.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Window(DocKey),
    /// A workspace that had no window yet when its engine went (`Client::unshown`).
    Unshown(WorkspaceInfo),
}

pub(crate) struct Reattach {
    queue: VecDeque<Item>,
    step: Step,
    autosaves: Option<Vec<RecoveryEntryInfo>>,
    report: Reattached,
}

impl Reattach {
    /// What the engine opened for a window that was not bound to it yet.
    pub(crate) fn opened(self) -> Option<DocId> {
        let (Step::Open(call) | Step::Bind(call, _)) = self.step else {
            return None;
        };
        match call.take()?.ok()?.data? {
            ResultData::Opened { doc } => Some(doc),
            _ => None,
        }
    }
}

/// What is known of the window being bound.
struct Window {
    item: Item,
    id: WorkspaceId,
    name: String,
    path: Option<String>,
    dirty: bool,
    maybe_template: bool,
    turned_down: HashSet<i64>,
}

/// A window on another computer's show, being joined again: by its address, never from an
/// autosave, as the show is that computer's.
pub(crate) struct Rejoin {
    pub key: DocKey,
    call: Call,
}

impl Client {
    /// Joins again the other computers' shows whose windows wait for it. Each on its own: one that
    /// cannot be reached holds up neither the shows of this computer nor the others.
    fn begin_rejoins(&mut self) {
        let waiting: Vec<(DocKey, WorkspaceId, Option<String>)> = self
            .docs()
            .iter()
            .filter(|d| d.detached && d.is_remote())
            .filter(|d| !self.rejoins.iter().any(|r| r.key == d.key))
            .map(|d| {
                let address = d.store.remote.as_ref().map(|r| r.address.clone());
                (d.key, d.store.workspace().id, address)
            })
            .collect();
        for (key, workspace, address) in waiting {
            let Some(address) = address else {
                self.drop_doc(key);
                continue;
            };
            let call = self.app_request(Request::JoinShow {
                address,
                code: None,
                workspace: Some(workspace),
                found: None,
            });
            self.rejoins.push(Rejoin { key, call });
        }
    }

    pub(crate) fn advance_rejoins(&mut self) {
        let mut done = false;
        for rejoin in std::mem::take(&mut self.rejoins) {
            let Some(answer) = rejoin.call.take() else {
                self.rejoins.push(rejoin);
                continue;
            };
            let failure = match answer {
                // Its window was closed meanwhile: the show is left again.
                answer if self.doc(rejoin.key).is_none() => {
                    if let Ok(Some(ResultData::Opened { doc })) = answer.map(|body| body.data) {
                        self.leave(doc);
                    }
                    done = true;
                    continue;
                }
                Ok(body) => match body.data {
                    Some(ResultData::Opened { doc }) => {
                        self.bind(rejoin.key, doc);
                        done = true;
                        continue;
                    }
                    _ => strings::REATTACH_NOT_OPENED.to_owned(),
                },
                // The engine went again: it starts over with the next connection.
                Err(Failure::NotConnected | Failure::Disconnected) => continue,
                Err(failure) => strings::failure(&failure),
            };
            done = true;
            let name = self.doc(rejoin.key).map(|d| d.name().to_owned());
            self.drop_doc(rejoin.key);
            self.push_event(ClientEvent::Reattached(Reattached {
                failed: vec![(name.unwrap_or_default(), failure)],
                ..Reattached::default()
            }));
        }
        if done {
            self.sync_docs();
        }
    }

    /// Starts binding the windows that wait for it, if any.
    pub(crate) fn begin_reattach(&mut self) {
        self.begin_rejoins();
        if self.reattach.is_some() || !(self.is_reattaching() || !self.lost.is_empty()) {
            return;
        }
        // Windows with a file first: an untitled one's autosave can name a show file, and that
        // file's own window must have it by then.
        let ours = |d: &&crate::client::Doc| d.detached && !d.is_remote();
        let windows = self.docs().iter().filter(ours);
        let (saved, untitled): (Vec<_>, Vec<_>) = windows
            .map(|d| (Item::Window(d.key), d.store.document.path.is_some()))
            .chain((self.unshown.iter()).map(|w| (Item::Unshown(w.clone()), w.path.is_some())))
            .partition(|(_, has_path)| *has_path);
        self.reattach = Some(Reattach {
            queue: saved.into_iter().chain(untitled).map(|(i, _)| i).collect(),
            step: Step::Next,
            autosaves: None,
            report: Reattached {
                failed: std::mem::take(&mut self.lost),
                ..Reattached::default()
            },
        });
    }

    pub(crate) fn advance_reattach(&mut self) {
        while let Some(mut job) = self.reattach.take() {
            let Some(window) = job.queue.front().and_then(|item| self.window(item)) else {
                if job.queue.pop_front().is_some() {
                    // Its window was closed meanwhile.
                    job.step = Step::Next;
                    self.reattach = Some(job);
                    continue;
                }
                self.sync_docs();
                self.push_event(ClientEvent::Reattached(job.report));
                return;
            };
            match self.step(&mut job, &window) {
                Progress::Waiting => {
                    self.reattach = Some(job);
                    return;
                }
                Progress::On => self.reattach = Some(job),
                // The engine went again: it starts over with the next connection.
                Progress::Interrupted => {
                    self.lost = job.report.failed;
                    return;
                }
            }
        }
    }

    fn window(&self, item: &Item) -> Option<Window> {
        let key = match item {
            Item::Window(key) => *key,
            Item::Unshown(info) => {
                return self.unshown.contains(info).then(|| Window {
                    item: item.clone(),
                    id: info.workspace_id,
                    name: info.name.clone(),
                    path: info.path.clone(),
                    dirty: info.dirty,
                    maybe_template: info.from_template,
                    turned_down: HashSet::new(),
                });
            }
        };
        let doc = self.doc(key).filter(|d| d.detached)?;
        Some(Window {
            item: item.clone(),
            id: doc.store.workspace().id,
            name: doc.name().to_owned(),
            path: doc.store.document.path.clone(),
            dirty: doc.store.document.dirty,
            maybe_template: doc.maybe_template,
            turned_down: doc.turned_down.clone(),
        })
    }

    fn step(&mut self, job: &mut Reattach, window: &Window) -> Progress {
        match &job.step {
            Step::Next => {
                job.step = match &window.path {
                    Some(path) => Step::Open(self.open(path, None)),
                    None if job.autosaves.is_none() => {
                        Step::Scan(self.document_request(Request::ScanRecovery))
                    }
                    None => return self.open_untitled(job, window),
                };
                Progress::On
            }
            Step::Open(call) => {
                let Some(answer) = call.take() else {
                    return Progress::Waiting;
                };
                if let (Ok(body), Some(path)) = (&answer, &window.path)
                    && let Some(ResultData::RecoveryOffer { modified_ms, .. }) = &body.data
                {
                    // An autosave newer than the file: with unsaved changes, the window showed it,
                    // unless it is one the operator turned down before making others.
                    let restore = window.dirty && !window.turned_down.contains(modified_ms);
                    let (choice, source) = if restore {
                        (RecoveryChoice::Restore, Source::Autosave)
                    } else {
                        (RecoveryChoice::Ignore, file_source(window))
                    };
                    job.step = Step::Bind(self.open(path, Some(choice)), source);
                    return Progress::On;
                }
                self.finish(job, window, answer, file_source(window))
            }
            Step::Bind(call, source) => {
                let source = *source;
                match call.take() {
                    None => Progress::Waiting,
                    Some(answer) => self.finish(job, window, answer, source),
                }
            }
            Step::Scan(call) => match call.take() {
                None => Progress::Waiting,
                Some(Err(Failure::NotConnected | Failure::Disconnected)) => Progress::Interrupted,
                Some(answer) => {
                    job.autosaves = Some(match answer.map(|body| body.data) {
                        Ok(Some(ResultData::RecoveryEntries { entries })) => entries,
                        _ => Vec::new(),
                    });
                    self.open_untitled(job, window)
                }
            },
        }
    }

    /// Only an autosave holds a workspace never saved, an untouched copy of a template included.
    /// One with no changes that was no such copy is blank, and never a copy of the default.
    fn open_untitled(&mut self, job: &mut Reattach, window: &Window) -> Progress {
        let autosaves = job.autosaves.as_deref().unwrap_or_default();
        let mine = |e: &&RecoveryEntryInfo| e.workspace_id == window.id;
        let entry = autosaves
            .iter()
            .filter(mine)
            .find(|e| e.path_hash.is_none())
            .or_else(|| autosaves.iter().find(mine));
        let (request, source) = match entry {
            Some(entry) => (
                Request::OpenRecovery {
                    workspace_id: entry.workspace_id,
                    path_hash: entry.path_hash.clone(),
                    modified_ms: entry.modified_ms,
                    standby: match window.item {
                        Item::Window(key) => self.doc(key).and_then(Doc::left_at).map(Box::new),
                        Item::Unshown(_) => None,
                    },
                },
                // Untouched, it is as it was: no edit after the autosave is lost.
                if window.dirty {
                    Source::Autosave
                } else {
                    Source::File
                },
            ),
            None if !window.dirty && !window.maybe_template => {
                (Request::NewFromTemplate { name: None }, Source::File)
            }
            None => {
                self.fail(job, window, strings::REATTACH_NO_AUTOSAVE.to_owned());
                return Progress::On;
            }
        };
        job.step = Step::Bind(self.document_request(request), source);
        Progress::On
    }

    fn finish(
        &mut self,
        job: &mut Reattach,
        window: &Window,
        answer: Answer,
        source: Source,
    ) -> Progress {
        let (id, source) = match answer {
            Ok(body) => match body.data {
                Some(ResultData::Opened { doc }) if !self.is_taken(doc) => (doc, source),
                _ => {
                    self.fail(job, window, strings::REATTACH_NOT_OPENED.to_owned());
                    return Progress::On;
                }
            },
            Err(Failure::NotConnected | Failure::Disconnected) => return Progress::Interrupted,
            Err(failure) => {
                // Open in this run already (an attempt cut short): a dirty one is the autosave's.
                // The engine may have it by another path to the same file: only then the disk is
                // looked at, for this very show, which the engine has just read.
                let same = |w: &&WorkspaceInfo| {
                    w.path == window.path
                        || w.workspace_id == window.id
                            && (w.path.as_ref().zip(window.path.as_ref())).is_some_and(|(a, b)| {
                                crate::ui::files::same_file(a.as_ref(), b.as_ref())
                            })
                };
                let open = (failure.code() == Some(ErrorCode::AlreadyOpen))
                    .then(|| self.workspaces.iter().find(same))
                    .flatten()
                    .filter(|w| !self.is_taken(w.doc))
                    .map(|w| (w.doc, w.dirty));
                match open {
                    Some((doc, true)) if window.dirty => (doc, Source::Autosave),
                    Some((doc, _)) => (doc, file_source(window)),
                    None => {
                        self.fail(job, window, strings::failure(&failure));
                        return Progress::On;
                    }
                }
            }
        };
        match &window.item {
            Item::Window(key) => self.bind(*key, id),
            Item::Unshown(info) => {
                self.unshown.retain(|w| w != info);
                let listed = self.workspaces.iter().find(|w| w.doc == id).cloned();
                self.connect(listed.unwrap_or_else(|| WorkspaceInfo {
                    doc: id,
                    ..info.clone()
                }));
            }
        }
        match source {
            Source::File => {}
            Source::Autosave => job.report.restored.push(window.name.clone()),
            Source::FileEditsLost => job.report.edits_lost.push(window.name.clone()),
        }
        job.queue.pop_front();
        job.step = Step::Next;
        Progress::On
    }

    fn fail(&mut self, job: &mut Reattach, window: &Window, why: String) {
        match &window.item {
            Item::Window(key) => self.drop_doc(*key),
            Item::Unshown(info) => self.unshown.retain(|w| w != info),
        }
        job.report.failed.push((window.name.clone(), why));
        job.queue.pop_front();
        job.step = Step::Next;
    }
}

fn file_source(window: &Window) -> Source {
    if window.dirty {
        Source::FileEditsLost
    } else {
        Source::File
    }
}

enum Progress {
    On,
    Waiting,
    Interrupted,
}
