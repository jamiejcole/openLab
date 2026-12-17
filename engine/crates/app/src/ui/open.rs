// SPDX-License-Identifier: GPL-3.0-or-later

//! Opening, saving and recovering workspaces.

use std::path::{Path, PathBuf};

use openlab_core::protocol::{ErrorCode, RecoveryChoice, RecoveryEntryInfo, Request, ResultData};

use super::files::Wanted;
use super::questions::{Kind, Question};
use super::{App, Purpose};
use crate::client::{Answer, DocKey, Failure};
use crate::{cues, strings};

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
        let call = self.client.open(&path, recovery);
        self.opening += 1;
        self.then(call, move |app, answer| {
            app.opening = app.opening.saturating_sub(1);
            app.opened(&path, answer);
        });
    }

    fn opened(&mut self, path: &str, answer: Answer) {
        match answer.map(|body| body.data) {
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
                self.bring_forward = self
                    .client
                    .docs()
                    .iter()
                    .find(|d| d.store.document.path.as_deref() == Some(path))
                    .map(|d| d.key);
            }
            Err(failure) => {
                self.problem(None, strings::NOT_OPENED, strings::failure(&failure));
            }
        }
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
        self.pick(wanted, Purpose::SaveAs { doc: key, leaving });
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
                if leaving {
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
