// SPDX-License-Identifier: GPL-3.0-or-later

//! Closing workspaces and quitting: asks before playing cues are stopped, then about each
//! workspace with unsaved changes, and only then closes anything. Cancel anywhere keeps all.

use std::time::Duration;

use eframe::egui::Context;
use openlab_core::protocol::ErrorCode;

use super::App;
use super::questions::{Kind, Question};
use crate::client::{DocKey, Failure};
use crate::strings;

pub(super) struct Leaving {
    /// Quit the app after it; otherwise close these workspaces.
    quit: bool,
    /// Still to be asked about, next last.
    left: Vec<DocKey>,
    /// The operator is being asked, or a save is running.
    waiting: bool,
    stop_playing: bool,
    /// Asked about, and whether to drop their changes.
    settled: Vec<(DocKey, bool)>,
    /// Being closed.
    closing: usize,
}

impl Leaving {
    /// A workspace was saved for it.
    pub(super) fn saved(&mut self, key: DocKey) {
        self.settled.push((key, false));
        self.waiting = false;
    }
}

impl App {
    /// Starts closing one workspace, or all of them and the app.
    pub(super) fn leave(&mut self, only: Option<DocKey>) {
        if self.leaving.is_some() {
            return;
        }
        let mut left: Vec<DocKey> = match only {
            Some(key) => vec![key],
            None => self.client.docs().iter().map(|d| d.key).collect(),
        };
        left.reverse();
        let playing = left.iter().any(|k| {
            self.doc(*k)
                .is_some_and(|d| super::transport::is_playing(&d.store))
        });
        if playing {
            let kind = if only.is_none() {
                Kind::QuitPlaying
            } else {
                Kind::ClosePlaying
            };
            self.questions.push_back((only, Question::new(kind)));
        }
        self.leaving = Some(Leaving {
            quit: only.is_none(),
            left,
            waiting: playing,
            stop_playing: !playing,
            settled: Vec::new(),
            closing: 0,
        });
    }

    /// The answer to whether playing cues may be stopped, or (`discard`) about unsaved changes.
    pub(super) fn leave_answer(&mut self, doc: Option<DocKey>, go_on: bool, discard: Option<bool>) {
        let Some(leave) = &mut self.leaving else {
            return;
        };
        if !go_on {
            self.leaving = None;
            return;
        }
        match (discard, doc) {
            (None, _) => {
                leave.stop_playing = true;
                leave.waiting = false;
            }
            (Some(true), Some(doc)) => {
                leave.settled.push((doc, true));
                leave.waiting = false;
            }
            // Goes on once it is saved.
            (Some(false), Some(doc)) => self.save(doc, false, true),
            (Some(_), None) => self.leaving = None,
        }
    }

    /// One step further, when nothing is waited for.
    pub(super) fn leave_next(&mut self, ctx: &Context) {
        let Some(leave) = &mut self.leaving else {
            return;
        };
        if leave.waiting || !leave.stop_playing || leave.closing > 0 {
            return;
        }
        while let Some(key) = leave.left.pop() {
            let Some(doc) = self.client.doc(key) else {
                continue;
            };
            if doc.store.document.dirty {
                let name = doc.name().to_owned();
                leave.waiting = true;
                let question = Question::new(Kind::Unsaved { name });
                self.questions.push_back((Some(key), question));
                self.focus(ctx, key);
                return;
            }
            leave.settled.push((key, false));
        }
        let quit = leave.quit;
        // The engine's end closes what is saved; changes to be dropped it is told of one by one.
        let close: Vec<(DocKey, bool)> = std::mem::take(&mut leave.settled)
            .into_iter()
            .filter(|(_, discard)| *discard || !quit)
            .collect();
        if close.is_empty() {
            self.leaving = None;
            if quit {
                self.client.end(true);
                self.ended = true;
                ctx.request_repaint_after(Duration::ZERO);
            }
            return;
        }
        leave.closing = close.len();
        for (key, discard) in close {
            let call = self.client.close(key, discard);
            self.then(call, move |app, answer| app.closed(key, answer.err()));
        }
    }

    fn closed(&mut self, key: DocKey, failure: Option<Failure>) {
        if let Some(leave) = &mut self.leaving {
            leave.closing = leave.closing.saturating_sub(1);
        }
        let Some(failure) = failure else { return };
        if failure.code() == Some(ErrorCode::UnsavedChanges)
            && let Some(leave) = &mut self.leaving
            && let Some(doc) = self.client.doc(key)
        {
            // An edit on its way when it was looked at: asked about after all.
            leave.waiting = true;
            let name = doc.name().to_owned();
            let question = Question::new(Kind::Unsaved { name });
            self.questions.push_back((Some(key), question));
            return;
        }
        self.leaving = None;
        self.problem(Some(key), strings::NOT_CLOSED, strings::failure(&failure));
    }
}
