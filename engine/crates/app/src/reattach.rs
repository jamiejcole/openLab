// SPDX-License-Identifier: GPL-3.0-or-later

//! Taking the open workspaces up again in a new engine run: each window's show is opened there,
//! from its autosave when it had unsaved changes, and the window is bound to it.

use std::collections::{HashSet, VecDeque};

use openlab_core::WorkspaceId;
use openlab_core::protocol::{ErrorCode, RecoveryChoice, RecoveryEntryInfo, Request, ResultData};

use crate::client::{Answer, Call, Client, ClientEvent, DocKey, Failure};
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

pub(crate) struct Reattach {
    queue: VecDeque<DocKey>,
    step: Step,
    autosaves: Option<Vec<RecoveryEntryInfo>>,
    report: Reattached,
}

/// What is known of the window being bound.
struct Window {
    key: DocKey,
    id: WorkspaceId,
    name: String,
    path: Option<String>,
    dirty: bool,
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
        if self.reattach.is_some() || !self.is_reattaching() {
            return;
        }
        // Windows with a file first: an untitled one's autosave can name a show file, and that
        // file's own window must have it by then.
        let (saved, untitled): (Vec<_>, Vec<_>) = self
            .docs()
            .iter()
            .filter(|d| d.detached && !d.is_remote())
            .map(|d| (d.key, d.store.document.path.is_some()))
            .partition(|(_, has_path)| *has_path);
        self.reattach = Some(Reattach {
            queue: saved.into_iter().chain(untitled).map(|(k, _)| k).collect(),
            step: Step::Next,
            autosaves: None,
            report: Reattached::default(),
        });
    }

    pub(crate) fn advance_reattach(&mut self) {
        while let Some(mut job) = self.reattach.take() {
            let Some(window) = job.queue.front().and_then(|key| self.window(*key)) else {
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
                Progress::Interrupted => return,
            }
        }
    }

    fn window(&self, key: DocKey) -> Option<Window> {
        let doc = self.doc(key).filter(|d| d.detached)?;
        Some(Window {
            key,
            id: doc.store.workspace().id,
            name: doc.name().to_owned(),
            path: doc.store.document.path.clone(),
            dirty: doc.store.document.dirty,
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

    /// Only an autosave holds a workspace never saved; one with no changes is a new one.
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
                },
                Source::Autosave,
            ),
            None if !window.dirty => (Request::New {}, Source::File),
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
        let bound = |client: &Self, id| client.docs().iter().any(|d| !d.detached && d.id == id);
        let (id, source) = match answer {
            Ok(body) => match body.data {
                Some(ResultData::Opened { doc }) if !bound(self, doc) => (doc, source),
                _ => {
                    self.fail(job, window, strings::REATTACH_NOT_OPENED.to_owned());
                    return Progress::On;
                }
            },
            Err(Failure::NotConnected | Failure::Disconnected) => return Progress::Interrupted,
            Err(failure) => {
                // Open in this run already (an attempt cut short): a dirty one is the autosave's.
                let open = (failure.code() == Some(ErrorCode::AlreadyOpen))
                    .then(|| self.workspaces.iter().find(|w| w.path == window.path))
                    .flatten()
                    .filter(|w| !bound(self, w.doc))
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
        self.bind(window.key, id);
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
        self.drop_doc(window.key);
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
