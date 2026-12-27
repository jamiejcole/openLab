// SPDX-License-Identifier: GPL-3.0-or-later

//! Opening, saving and recovering workspaces.

use std::path::{Path, PathBuf};

use openlab_core::CueId;
use openlab_core::protocol::{
    DocId, ErrorCode, RecoveryChoice, RecoveryEntryInfo, Request, ResultData, TransportAction,
};

use super::files::{self, Wanted};
use super::questions::{Kind, Question};
use super::{App, Purpose};
use crate::client::{Answer, DocKey, Failure};
use crate::prefs::Launch;
use crate::{applog, cues, strings};

/// A workspace just opened whose open cue waits for its show to arrive.
pub(super) struct OpenCueWait {
    doc: DocId,
    /// Ctrl and Alt were held as it was asked for.
    skipped: bool,
    since: f64,
}

/// How long a workspace's show is waited for before its open cue is given up: an engine that
/// does not answer must not leave it waiting for ever.
const OPEN_CUE_WAIT: f64 = 5.0;

impl App {
    pub(super) fn new_workspace(&mut self) {
        let call = self.client.new_workspace();
        self.opening += 1;
        self.then(call, |app, answer| {
            app.opening = app.opening.saturating_sub(1);
            if let Err(failure) = answer {
                app.problem(None, strings::NOT_OPENED, strings::failure(&failure));
            }
        });
    }

    pub(super) fn open(&mut self, path: PathBuf, recovery: Option<RecoveryChoice>) {
        let Some(path) = path.to_str().map(str::to_owned) else {
            self.problem(None, strings::NOT_OPENED, strings::NOT_A_PATH.to_owned());
            return;
        };
        // The keys are read as the open is asked for: the answer comes later.
        let skipped = self.modifiers.ctrl && self.modifiers.alt;
        let call = self.client.open(&path, recovery);
        self.opening += 1;
        self.then(call, move |app, answer| {
            app.opening = app.opening.saturating_sub(1);
            app.opened(&path, answer, skipped);
        });
    }

    fn opened(&mut self, path: &str, answer: Answer, skipped: bool) {
        let restoring = self.restoring.iter().position(|p| p == path);
        if let Some(at) = restoring {
            self.restoring.remove(at);
        }
        match answer.map(|body| body.data) {
            Ok(Some(ResultData::Opened { doc })) => {
                self.prefs.opened(path);
                let since = self.now();
                self.open_cues.push(OpenCueWait {
                    doc,
                    skipped,
                    since,
                });
            }
            Ok(Some(ResultData::RecoveryOffer {
                path,
                workspace_name,
                modified_ms,
            })) => {
                let name = file_stem(&path).unwrap_or(workspace_name);
                self.questions.push_back((
                    None,
                    Question::new(Kind::Recovery {
                        path,
                        name,
                        modified_ms,
                    }),
                ));
            }
            Ok(_) => self.prefs.opened(path),
            Err(Failure::Engine(body)) if body.code == ErrorCode::AlreadyOpen => {
                // The path of another computer's show names no file of this one.
                let docs = self.client.docs().iter().filter(|d| !d.is_remote());
                let open: Vec<(DocKey, PathBuf)> = docs
                    .filter_map(|d| Some((d.key, d.store.document.path.as_ref()?.into())))
                    .collect();
                let path = PathBuf::from(path);
                self.bring_forward = open.iter().find(|(_, p)| *p == path).map(|(key, _)| *key);
                if self.bring_forward.is_none() {
                    // Another path to the same file. On a thread: a stalled disk never holds the
                    // window.
                    let (send, receive) = std::sync::mpsc::channel();
                    let wake = self.wake.clone();
                    let _ = (std::thread::Builder::new().name("open file".to_owned())).spawn(
                        move || {
                            let found = open.iter().find(|(_, p)| files::same_file(p, &path));
                            let _ = send.send(found.map(|(key, _)| *key));
                            wake();
                        },
                    );
                    self.seeking = Some(receive);
                }
            }
            // A file the launch reopens is never a dialog: the app may be starting in front of
            // a show. What could not be reopened is said once the rest are open.
            Err(failure) if restoring.is_some() => {
                let name = file_stem(path).unwrap_or_else(|| path.to_owned());
                let text = strings::not_reopened(&name, &strings::failure(&failure));
                applog::log(&format!("launch: {text}"));
                self.not_restored.push(text);
            }
            Err(failure) => {
                self.problem(None, strings::NOT_OPENED, strings::failure(&failure));
            }
        }
    }

    /// Carries out the launch choice, once, when the first engine answers. An engine that
    /// already runs workspaces (the app was started again under a running show) keeps them as
    /// the show: nothing is opened beside them. Files the app was started with open after it.
    pub(super) fn launch(&mut self) {
        self.launched = true;
        let now = self.now();
        self.updates.started(now);
        if !self.client.docs().is_empty() || self.client.listed() > 0 {
            applog::log(
                "launch: the engine already runs workspaces: the launch choice is not applied",
            );
            return;
        }
        match self.prefs.launch() {
            Launch::Launcher | Launch::Nothing => {}
            // Started by opening a show: that show, not a blank one beside it.
            Launch::NewBlank if self.to_open.is_empty() => self.new_workspace(),
            Launch::NewBlank => {}
            Launch::Restore => {
                for path in self.prefs.open_files().to_vec() {
                    self.restoring.push(path.clone());
                    self.open(PathBuf::from(path), None);
                }
            }
        }
    }

    /// Once the launch has reopened what it could and their windows are there, says what it
    /// could not: in the first window's footer, or over the launcher when nothing opened.
    pub(super) fn restored(&mut self) {
        let waiting = !self.restoring.is_empty() || !self.open_cues.is_empty();
        if waiting || self.not_restored.is_empty() {
            return;
        }
        let failed = std::mem::take(&mut self.not_restored);
        match self.client.docs().first().map(|d| d.key) {
            Some(key) => {
                for text in failed {
                    self.notice(key, text);
                }
            }
            None => self.problem(None, strings::NOT_OPENED, failed.join("\n")),
        }
    }

    /// The saved workspaces open now, for the next launch's reopening: not while the launch
    /// is still reopening them, a workspace is opening, the app is leaving or the engine is not
    /// reached, when the list would be a partial one.
    pub(super) fn note_open_files(&mut self) {
        let settled = self.launched
            && self.restoring.is_empty()
            && self.opening == 0
            && self.leaving.is_none()
            && !self.ended
            && self.client.is_connected()
            && !self.client.is_reattaching();
        if settled {
            let docs = self.client.docs().iter();
            let files = docs
                .filter(|d| !d.is_remote())
                .filter_map(|d| d.store.document.path.clone())
                .collect();
            self.prefs.set_open_files(files);
        }
    }

    /// Runs the open cue of each workspace whose show has arrived. One whose show does not
    /// come in time is given up, and the log says so.
    pub(super) fn open_cues_next(&mut self) {
        let now = self.now();
        for wait in std::mem::take(&mut self.open_cues) {
            let docs = self.client.docs().iter();
            let key = docs
                .filter(|d| d.id == wait.doc && !d.detached)
                .map(|d| d.key)
                .next();
            match key {
                Some(key) => self.open_cue(key, wait.skipped),
                None if now - wait.since < OPEN_CUE_WAIT => self.open_cues.push(wait),
                None => applog::log(strings::OPEN_CUE_NO_MODEL),
            }
        }
    }

    /// The workspace's open cue, started when it opens unless it is off, gone, skipped,
    /// disarmed or broken (each said in the footer), or asked about first when the operator
    /// wants that. Nothing here holds the open up.
    fn open_cue(&mut self, key: DocKey, skipped: bool) {
        let Some(doc) = self.client.doc(key) else {
            return;
        };
        let store = &doc.store;
        let settings = &store.workspace().settings;
        if !settings.open_cue_on {
            return;
        }
        let Some(cue) = settings.open_cue.and_then(|id| store.cue(id)) else {
            self.notice(key, strings::OPEN_CUE_GONE);
            return;
        };
        let id = cue.id;
        let number = cue
            .number
            .clone()
            .unwrap_or_else(|| cues::title(store, cue));
        let why = if skipped {
            Some(strings::open_cue_skipped(&number))
        } else if !cue.armed {
            Some(strings::open_cue_disarmed(&number))
        } else if store.cannot_play(cue) {
            Some(strings::open_cue_broken(&number))
        } else {
            None
        };
        if let Some(why) = why {
            self.notice(key, why);
            return;
        }
        if self.prefs.ask_open_cue() {
            let workspace = doc.name().to_owned();
            let kind = Kind::OpenCue {
                cue: id,
                number,
                workspace,
            };
            self.questions.push_back((Some(key), Question::new(kind)));
            return;
        }
        self.start_open_cue(key, id, number);
    }

    /// Says why something asked of another computer's show was not done.
    pub(super) fn refuse_remote(&mut self, key: DocKey, text: String, code: Option<ErrorCode>) {
        if let Some(doc) = self.client.doc_mut(key) {
            doc.refuse(text, code);
        }
    }

    pub(super) fn notice(&mut self, key: DocKey, text: impl Into<String>) {
        if let Some(doc) = self.client.doc_mut(key) {
            doc.notice(text);
        }
    }

    /// Starts the open cue; a refusal is said in the footer.
    pub(super) fn start_open_cue(&mut self, key: DocKey, cue: CueId, number: String) {
        // The workspace may have been closed while the question was up.
        if self.client.doc(key).is_none() {
            return;
        }
        let call = self.client.transport_quiet(
            key,
            TransportAction::Start {
                cue,
                audition: false,
            },
        );
        self.then(call, move |app, answer| {
            if let Err(failure) = answer {
                let why = strings::failure(&failure);
                app.notice(key, strings::open_cue_failed(&number, &why));
            }
        });
    }

    /// Shows the autosaves there are. `offered`: after an unclean end, so only if there are any.
    pub(super) fn recover(&mut self, offered: bool) {
        let call = self.client.document_request(Request::ScanRecovery);
        self.then(call, move |app, answer| match answer.map(|b| b.data) {
            Ok(Some(ResultData::RecoveryEntries { entries })) => {
                // An autosave moved aside is older work: worth listing, not worth asking about.
                let worth = entries.iter().any(|e| !e.stale);
                if !offered || (worth && app.windows.is_empty()) {
                    let question = Question::new(Kind::Recover { entries });
                    app.questions.push_back((None, question));
                }
            }
            Err(failure) if !offered => {
                app.problem(None, strings::NOT_OPENED, strings::failure(&failure));
            }
            _ => {}
        });
    }

    pub(super) fn open_autosave(&mut self, entry: &RecoveryEntryInfo) {
        let call = self.client.document_request(Request::OpenRecovery {
            workspace_id: entry.workspace_id,
            path_hash: entry.path_hash.clone(),
            modified_ms: entry.modified_ms,
            standby: None,
        });
        self.opening += 1;
        self.then(call, |app, answer| {
            app.opening = app.opening.saturating_sub(1);
            if let Err(failure) = answer {
                app.problem(None, strings::NOT_OPENED, strings::failure(&failure));
            }
        });
    }

    pub(super) fn delete_autosave(&mut self, entry: &RecoveryEntryInfo) {
        let call = self.client.document_request(Request::DiscardRecovery {
            workspace_id: entry.workspace_id,
            path_hash: entry.path_hash.clone(),
            modified_ms: entry.modified_ms,
        });
        self.then(call, |app, answer| {
            if let Err(failure) = answer {
                app.problem(None, strings::NOT_OPENED, strings::failure(&failure));
            }
            app.recover(false);
        });
    }

    /// Saves where it was saved before, or asks where. `leaving`: the window closes after it.
    pub(super) fn save(&mut self, key: DocKey, elsewhere: bool, leaving: bool) {
        let Some(doc) = self.doc(key) else { return };
        let path = doc.store.document.path.clone();
        if doc.is_remote() {
            // Where a show is first saved is chosen on its own computer.
            if path.is_none() {
                self.refuse_remote(key, strings::collab::NEVER_SAVED.to_owned(), None);
                return;
            }
            let call = self.client.request(key, Request::Save);
            self.then(call, move |app, answer| match answer {
                Ok(_) => app.notice(key, strings::SAVED),
                Err(failure) => {
                    app.refuse_remote(key, strings::failure(&failure), failure.code());
                }
            });
            return;
        }
        if path.is_some() && !elsewhere {
            let call = self.client.request(key, Request::Save);
            self.then(call, move |app, answer| {
                app.saved(key, path.as_deref(), answer, leaving);
            });
            return;
        }
        let folder = path
            .as_deref()
            .and_then(|p| Path::new(p).parent())
            .map(Path::to_owned);
        let wanted = Wanted::SaveAs {
            name: doc.name().to_owned(),
            folder,
        };
        // Another file dialog is up and a second cannot be: the close waits for nothing, so it
        // ends, and the operator asks again once that dialog is answered.
        if !self.pick(wanted, Purpose::SaveAs { doc: key, leaving }) && leaving {
            self.leaving = None;
        }
    }

    fn saved(&mut self, key: DocKey, path: Option<&str>, answer: Answer, leaving: bool) {
        match answer {
            Ok(_) => {
                if let Some(path) = path {
                    self.prefs.opened(path);
                }
                if let Some(doc) = self.client.doc_mut(key) {
                    doc.notice(strings::SAVED);
                }
                if leaving && let Some(leave) = &mut self.leaving {
                    leave.saved(key);
                }
            }
            Err(failure) => {
                if leaving && self.leaving.as_ref().is_some_and(|l| l.waits_for(key)) {
                    self.leaving = None;
                }
                self.problem(Some(key), strings::NOT_SAVED, strings::failure(&failure));
            }
        }
    }

    /// A file dialog's answer.
    pub(super) fn chosen(&mut self, path: PathBuf, purpose: Purpose) {
        match purpose {
            Purpose::Open => self.open(path, None),
            Purpose::SaveAs { doc, leaving } => {
                let Some(path) = path.to_str().map(str::to_owned) else {
                    self.leaving = None;
                    self.problem(
                        Some(doc),
                        strings::NOT_SAVED,
                        strings::NOT_A_PATH.to_owned(),
                    );
                    return;
                };
                let call = self
                    .client
                    .request(doc, Request::SaveAs { path: path.clone() });
                self.then(call, move |app, answer| {
                    app.saved(doc, Some(&path), answer, leaving);
                });
            }
            Purpose::Then(then) => then(self, path),
            Purpose::Media { doc, cue } => {
                let Some(path) = path.to_str() else {
                    if let Some(doc) = self.client.doc_mut(doc) {
                        doc.notice(strings::NOT_A_PATH);
                    }
                    return;
                };
                let value = Some(openlab_core::MediaRef::new(path));
                let command = cues::set(cue, openlab_core::CueProperty::Media { value });
                self.client.edit(doc, command, None);
            }
        }
    }
}

fn file_stem(path: &str) -> Option<String> {
    let file = path.rsplit(['/', '\\']).next()?;
    Some(
        file.rsplit_once('.')
            .map_or(file, |(stem, _)| stem)
            .to_owned(),
    )
}
