// SPDX-License-Identifier: GPL-3.0-or-later

//! Closing workspaces and quitting, as the macOS app does (AppController+Lifecycle.swift:95-148,
//! :170-210): asks before playing cues are stopped or a workspace in Show Mode is closed, then
//! about each workspace's close cue, then about each workspace with unsaved changes; only then
//! runs the close cues chosen, waiting a while for each to end, and closes. Cancel anywhere keeps
//! all. Close All closes one workspace after another; Cancel on one keeps it and the rest.
//!
//! A workspace the engine closes while it is being asked about (an engine that restarted and
//! could not take it up again) is dropped from the close and the rest goes on: a Close or Quit
//! the operator asked for is never left waiting for an answer about a workspace that is gone.

use std::time::Duration;

use eframe::egui::Context;
use openlab_core::CueId;
use openlab_core::protocol::{ErrorCode, TransportAction, WireCueState};

use super::App;
use super::questions::{Kind, Question, Reply};
use crate::client::{Doc, DocKey, Failure};
use crate::{cues, strings};

/// How long a close cue is waited for to end before the workspace closes anyway (the Mac's
/// bound): a cue that runs on must not hold the close up.
const CLOSE_CUE_WAIT: f64 = 5.0;
/// How long a quit waits for the engine to close the workspaces whose changes are dropped.
const QUIT_WAIT: f64 = 5.0;

/// How long another computer may take to answer the last edit sent to it before its window closes
/// anyway.
pub(super) const REMOTE_ANSWER_WAIT: f64 = 3.0;

/// A workspace's close cue that can be offered, and the number the question names.
#[derive(Clone)]
struct CloseCue {
    key: DocKey,
    cue: CueId,
    number: String,
}

/// A close cue started: done once it has been seen to play and is not live any more.
struct Running {
    offer: CloseCue,
    played_before: bool,
    seen_live: bool,
    since: f64,
}

pub(super) struct Leaving {
    /// Quit the app after it; otherwise close these workspaces.
    quit: bool,
    /// Still to be asked about, next last.
    left: Vec<DocKey>,
    /// The operator is being asked, or a save is running; `about`: the workspace that is for.
    waiting: bool,
    about: Option<DocKey>,
    stop_playing: bool,
    /// Asked about, and whether to drop their changes.
    settled: Vec<(DocKey, bool)>,
    /// Being closed, and since when.
    closing: usize,
    closing_since: f64,
    /// Close cues still to be asked about, next last.
    offers: Vec<CloseCue>,
    /// Close cues to run once nothing can cancel, next last, and the one running.
    to_run: Vec<CloseCue>,
    running: Option<Running>,
    /// Close All: the workspaces to close after this one, next last.
    next: Vec<DocKey>,
}

impl Leaving {
    /// A workspace was saved for it.
    pub(super) fn saved(&mut self, key: DocKey) {
        if self.about == Some(key) {
            self.settled.push((key, false));
            self.answered();
        }
    }

    /// Whether a save that failed was the one waited for: a workspace already dropped from the
    /// close does not end it.
    pub(super) fn waits_for(&self, key: DocKey) -> bool {
        self.waiting && self.about == Some(key)
    }

    /// The start of `key`'s close cue `cue` was refused: it is not waited for. A refusal that
    /// comes after its wait ran out ends nothing, as the close cue running then is another's.
    fn not_started(&mut self, key: DocKey, cue: CueId) {
        if self.runs(key, cue) {
            self.running = None;
        }
    }

    /// Whether `key`'s close cue `cue` is the one being waited for.
    fn runs(&self, key: DocKey, cue: CueId) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.offer.key == key && r.offer.cue == cue)
    }

    fn ask(&mut self, about: Option<DocKey>) {
        self.waiting = true;
        self.about = about;
    }

    fn answered(&mut self) {
        self.waiting = false;
        self.about = None;
    }
}

impl App {
    /// Starts closing one workspace, or all of them and the app. While a close or quit is under
    /// way another is not started, but what it waits for is looked at again first.
    pub(super) fn leave(&mut self, only: Option<DocKey>) {
        self.forget_gone();
        if let Some(key) = only.filter(|k| self.is_remote(*k)) {
            self.leave_remote(key);
            return;
        }
        if self.leaving.is_some() {
            return;
        }
        let mut left: Vec<DocKey> = match only {
            Some(key) => vec![key],
            // Another computer's show goes on there: nothing is asked about it.
            None => self.local_docs(),
        };
        let mut offers: Vec<CloseCue> = left.iter().filter_map(|k| self.close_cue(*k)).collect();
        left.reverse();
        offers.reverse();
        // A workspace asked about its close cue is told there that cues play and that it is in
        // Show Mode, so the confirmation is for those that ask nothing else; playing outranks
        // Show Mode.
        let unasked: Vec<&Doc> = left
            .iter()
            .filter(|k| !offers.iter().any(|o| o.key == **k))
            .filter_map(|k| self.doc(*k))
            .collect();
        let playing = unasked
            .iter()
            .any(|d| super::transport::is_playing(&d.store));
        let kind = match (only, playing) {
            (None, true) => Some(Kind::QuitPlaying),
            (Some(_), true) => Some(Kind::ClosePlaying),
            (None, false) => unasked
                .iter()
                .any(|d| d.show_mode())
                .then_some(Kind::QuitShowMode),
            (Some(_), false) => {
                unasked
                    .iter()
                    .find(|d| d.show_mode())
                    .map(|d| Kind::CloseShowMode {
                        name: d.name().to_owned(),
                    })
            }
        };
        let asking = kind.is_some();
        if let Some(kind) = kind {
            self.questions.push_back((only, Question::new(kind)));
        }
        self.leaving = Some(Leaving {
            quit: only.is_none(),
            left,
            waiting: asking,
            about: only.filter(|_| asking),
            stop_playing: !asking,
            settled: Vec::new(),
            closing: 0,
            closing_since: 0.0,
            offers,
            to_run: Vec::new(),
            running: None,
            next: Vec::new(),
        });
    }

    /// File > Close All: each workspace is closed as Close closes it, one after another
    /// (AppController+Lifecycle.swift:129-135); Cancel on one keeps it and those after it.
    pub(super) fn close_all(&mut self) {
        let docs = self.client.docs().iter();
        let remotes: Vec<DocKey> = docs.filter(|d| d.is_remote()).map(|d| d.key).collect();
        for key in remotes {
            self.leave_remote(key);
        }
        let mut keys = self.local_docs();
        keys.reverse();
        // Asked for while a close is under way, it closes every workspace after that one (a
        // quit closes them all already); the one being closed is gone by then and is skipped.
        self.forget_gone();
        if let Some(leave) = &mut self.leaving {
            if !leave.quit {
                leave.next = keys;
            }
            return;
        }
        self.close_each(keys);
    }

    fn is_remote(&self, key: DocKey) -> bool {
        self.client.doc(key).is_some_and(Doc::is_remote)
    }

    fn local_docs(&self) -> Vec<DocKey> {
        let docs = self.client.docs().iter();
        docs.filter(|d| !d.is_remote()).map(|d| d.key).collect()
    }

    /// Closes the window on another computer's show, which goes on there: nothing is asked, and
    /// nothing is lost but what is typed and not sent, which goes first if it may.
    fn leave_remote(&mut self, key: DocKey) {
        if !self.leaving_remotes.iter().any(|(k, _)| *k == key) {
            let now = self.now();
            self.leaving_remotes.push((key, now));
        }
    }

    /// Closes the remote windows asked for whose show computer has answered what was sent to it,
    /// or has had its time.
    pub(super) fn leave_remotes(&mut self, ctx: &Context) {
        let now = self.now();
        for (key, since) in std::mem::take(&mut self.leaving_remotes) {
            let waits = self.client.answering(key)
                && !self.client.doc(key).is_some_and(Doc::link_down)
                && now - since < REMOTE_ANSWER_WAIT;
            if waits {
                self.leaving_remotes.push((key, since));
                ctx.request_repaint_after(Duration::from_millis(50));
                continue;
            }
            let call = self.client.close(key, true);
            self.then(call, move |app, answer| {
                if let Err(failure) = answer {
                    app.refuse_remote(key, strings::failure(&failure), failure.code());
                }
            });
        }
    }

    /// Whether a quit waits for other computers to answer what was just sent to them.
    fn remotes_answer(&mut self, ctx: &Context) -> bool {
        let docs = self.client.docs().iter();
        let waits = docs
            .filter(|d| d.is_remote() && !d.link_down())
            .any(|d| self.client.answering(d.key));
        let now = self.now();
        let since = *self.quit_since.get_or_insert(now);
        if waits && now - since < REMOTE_ANSWER_WAIT {
            ctx.request_repaint_after(Duration::from_millis(50));
            return true;
        }
        self.quit_since = None;
        false
    }

    /// Closes the last of `keys`, then the others.
    fn close_each(&mut self, mut keys: Vec<DocKey>) {
        keys.retain(|key| self.client.doc(*key).is_some());
        let Some(first) = keys.pop() else { return };
        self.leave(Some(first));
        if let Some(leave) = &mut self.leaving {
            leave.next = keys;
        }
    }

    /// Drops from the close a workspace that is gone (the engine closed it, or one that
    /// restarted could not take it up again). A question about it went with its window, so
    /// what was waited for is no longer waited for.
    fn forget_gone(&mut self) {
        let client = &self.client;
        let Some(leave) = &mut self.leaving else {
            return;
        };
        let here = |key: &DocKey| client.doc(*key).is_some();
        leave.left.retain(here);
        leave.offers.retain(|o| here(&o.key));
        leave.to_run.retain(|o| here(&o.key));
        leave.settled.retain(|(key, _)| here(key));
        if leave.waiting && leave.about.is_some_and(|key| !here(&key)) {
            leave.answered();
            // The question was about stopping its cues or leaving its Show Mode: nothing of it
            // is left to stop.
            leave.stop_playing = true;
        }
    }

    /// The close cue of `key` to offer, if it has one that can run. One that is gone, disarmed
    /// or broken is not offered, and the footer says so (AppController+StartCues.swift:97).
    fn close_cue(&mut self, key: DocKey) -> Option<CloseCue> {
        let doc = self.client.doc(key)?;
        let store = &doc.store;
        let settings = &store.workspace().settings;
        if !settings.close_cue_on {
            return None;
        }
        let Some(cue) = settings.close_cue.and_then(|id| store.cue(id)) else {
            self.notice(key, strings::CLOSE_CUE_GONE);
            return None;
        };
        let id = cue.id;
        let number = cue
            .number
            .clone()
            .unwrap_or_else(|| cues::title(store, cue));
        let why = if !cue.armed {
            Some(strings::close_cue_disarmed(&number))
        } else if store.state(id).state == WireCueState::Broken || !store.problems(id).is_empty() {
            Some(strings::close_cue_broken(&number))
        } else {
            None
        };
        if let Some(why) = why {
            self.notice(key, why);
            return None;
        }
        Some(CloseCue {
            key,
            cue: id,
            number,
        })
    }

    /// Run Cue (kept to run once nothing can cancel), Don't Run, or Cancel, which keeps all.
    pub(super) fn close_cue_answer(
        &mut self,
        doc: Option<DocKey>,
        cue: CueId,
        number: &str,
        reply: Reply,
    ) {
        let Some(leave) = &mut self.leaving else {
            return;
        };
        match (reply, doc) {
            (Reply::Yes, Some(key)) => {
                let number = number.to_owned();
                leave.to_run.insert(0, CloseCue { key, cue, number });
                leave.answered();
            }
            (Reply::Discard, _) => leave.answered(),
            _ => self.leaving = None,
        }
    }

    /// Asks about the next close cue. True: a question is up.
    fn ask_close_cue(&mut self, ctx: &Context) -> bool {
        let Some(leave) = &mut self.leaving else {
            return false;
        };
        while let Some(offer) = leave.offers.pop() {
            let Some(doc) = self.client.doc(offer.key) else {
                continue;
            };
            leave.ask(Some(offer.key));
            let kind = Kind::CloseCue {
                cue: offer.cue,
                number: offer.number,
                workspace: doc.name().to_owned(),
                playing: super::transport::is_playing(&doc.store),
                show_mode: doc.show_mode(),
            };
            self.questions
                .push_back((Some(offer.key), Question::new(kind)));
            self.focus(ctx, offer.key);
            return true;
        }
        false
    }

    /// Starts the close cues chosen, one after another, each waited for until it ends or
    /// [`CLOSE_CUE_WAIT`] passes (AppController+StartCues.swift:133). True: one is running.
    fn run_close_cues(&mut self, ctx: &Context) -> bool {
        let now = ctx.input(|i| i.time);
        let Some(leave) = &mut self.leaving else {
            return false;
        };
        if let Some(run) = &mut leave.running {
            let store = self.client.doc(run.offer.key).map(|d| &d.store);
            let live = store.is_some_and(|s| s.active().any(|(id, _)| id == run.offer.cue));
            run.seen_live |= live;
            let played = store.is_some_and(|s| s.played.contains(&run.offer.cue));
            let ended = !live
                && (if run.played_before {
                    run.seen_live
                } else {
                    played
                });
            if store.is_some() && !ended && now - run.since < CLOSE_CUE_WAIT {
                ctx.request_repaint_after(Duration::from_millis(50));
                return true;
            }
            leave.running = None;
        }
        while let Some(offer) = leave.to_run.pop() {
            let Some(doc) = self.client.doc(offer.key) else {
                continue;
            };
            let played_before = doc.store.played.contains(&offer.cue);
            let (key, cue, number) = (offer.key, offer.cue, offer.number.clone());
            leave.running = Some(Running {
                offer,
                played_before,
                seen_live: false,
                since: now,
            });
            let call = self.client.transport_quiet(
                key,
                TransportAction::Start {
                    cue,
                    audition: false,
                },
            );
            // A refusal is a notice; the close goes on.
            self.then(call, move |app, answer| {
                if let Err(failure) = answer {
                    let why = strings::failure(&failure);
                    app.notice(key, strings::close_cue_failed(&number, &why));
                    // The engine went before it answered: closing on would only drop the window
                    // of a workspace the new engine may still have, so a close (not a quit, which
                    // goes on as the Mac's does) ends here. Only while this cue is still the one
                    // waited for: a close already sent says its own failure.
                    let gone = matches!(failure, Failure::Disconnected | Failure::NotConnected);
                    if gone
                        && app
                            .leaving
                            .as_ref()
                            .is_some_and(|l| !l.quit && l.runs(key, cue))
                    {
                        app.leaving = None;
                        app.problem(Some(key), strings::NOT_CLOSED, why);
                        return;
                    }
                    if let Some(leave) = &mut app.leaving {
                        leave.not_started(key, cue);
                    }
                }
            });
            ctx.request_repaint_after(Duration::from_millis(50));
            return true;
        }
        false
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
                leave.answered();
            }
            (Some(true), Some(doc)) => {
                leave.settled.push((doc, true));
                leave.answered();
            }
            // Goes on once it is saved.
            (Some(false), Some(doc)) => self.save(doc, false, true),
            (Some(_), None) => self.leaving = None,
        }
    }

    /// One step further, when nothing is waited for.
    pub(super) fn leave_next(&mut self, ctx: &Context) {
        self.forget_gone();
        let Some(leave) = &mut self.leaving else {
            return;
        };
        let now = ctx.input(|i| i.time);
        if leave.quit && leave.closing > 0 {
            // An engine that does not answer keeps no quit: it still sees the app go, and saves
            // what was to be dropped as an autosave.
            let left = QUIT_WAIT - (now - leave.closing_since);
            if left > 0.0 {
                ctx.request_repaint_after(Duration::from_secs_f64(left));
            } else {
                crate::applog::log("the engine did not close a workspace in time at quit");
                leave.closing = 0;
            }
        }
        if leave.waiting || !leave.stop_playing || leave.closing > 0 {
            return;
        }
        if self.ask_close_cue(ctx) {
            return;
        }
        let Some(leave) = &mut self.leaving else {
            return;
        };
        while let Some(&key) = leave.left.last() {
            let Some(doc) = self.client.doc(key) else {
                leave.left.pop();
                continue;
            };
            // What the close ended the typing of (or any edit just sent) is not in `dirty` until
            // the engine has taken it: without the wait, a workspace saved before it would close
            // without asking and the change would be lost.
            if self.client.answering(key) {
                return;
            }
            leave.left.pop();
            if doc.store.document.dirty {
                let name = doc.name().to_owned();
                leave.ask(Some(key));
                let question = Question::new(Kind::Unsaved { name });
                self.questions.push_back((Some(key), question));
                self.focus(ctx, key);
                return;
            }
            leave.settled.push((key, false));
        }
        // Only now that nothing can cancel the close: a cue run for a workspace that then
        // stayed open would have gone off for nothing.
        if self.run_close_cues(ctx) {
            return;
        }
        let Some(leave) = &mut self.leaving else {
            return;
        };
        let quit = leave.quit;
        if quit && self.remotes_answer(ctx) {
            return;
        }
        let Some(leave) = &mut self.leaving else {
            return;
        };
        // The engine's end closes what is saved; changes to be dropped it is told of one by one.
        let close: Vec<(DocKey, bool)> = std::mem::take(&mut leave.settled)
            .into_iter()
            .filter(|(_, discard)| *discard || !quit)
            .collect();
        if close.is_empty() {
            let next = std::mem::take(&mut leave.next);
            self.leaving = None;
            if quit {
                self.client.end(true);
                self.ended = true;
                ctx.request_repaint_after(Duration::ZERO);
            } else {
                self.close_each(next);
            }
            return;
        }
        leave.closing = close.len();
        leave.closing_since = now;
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
        // Closed meanwhile by the engine itself: what was asked for is done.
        if self.client.doc(key).is_none() {
            return;
        }
        if failure.code() == Some(ErrorCode::UnsavedChanges)
            && let Some(leave) = &mut self.leaving
            && let Some(doc) = self.client.doc(key)
        {
            // An edit on its way when it was looked at: asked about after all.
            leave.ask(Some(key));
            let name = doc.name().to_owned();
            let question = Question::new(Kind::Unsaved { name });
            self.questions.push_back((Some(key), question));
            return;
        }
        if self.leaving.as_ref().is_some_and(|l| l.quit) {
            let why = strings::failure(&failure);
            crate::applog::log(&format!("a workspace was not closed at quit: {why}"));
            return;
        }
        self.leaving = None;
        self.problem(Some(key), strings::NOT_CLOSED, strings::failure(&failure));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaving() -> Leaving {
        Leaving {
            quit: true,
            left: Vec::new(),
            waiting: false,
            about: None,
            stop_playing: true,
            settled: Vec::new(),
            closing: 0,
            closing_since: 0.0,
            offers: Vec::new(),
            to_run: Vec::new(),
            running: None,
            next: Vec::new(),
        }
    }

    fn running(key: u64, cue: u128) -> Running {
        Running {
            offer: CloseCue {
                key: DocKey(key),
                cue: CueId(uuid::Uuid::from_u128(cue)),
                number: "2".into(),
            },
            played_before: false,
            seen_live: false,
            since: 0.0,
        }
    }

    #[test]
    fn a_close_cue_refused_after_its_wait_ran_out_leaves_the_next_one_running() {
        let mut leave = leaving();
        // The first workspace's start was held up past its wait, so the second's runs now.
        leave.running = Some(running(2, 2));
        leave.not_started(DocKey(1), CueId(uuid::Uuid::from_u128(2)));
        assert!(
            leave
                .running
                .as_ref()
                .is_some_and(|r| r.offer.key == DocKey(2))
        );
        // Its own refusal ends it.
        leave.not_started(DocKey(2), CueId(uuid::Uuid::from_u128(2)));
        assert!(leave.running.is_none());
    }
}
