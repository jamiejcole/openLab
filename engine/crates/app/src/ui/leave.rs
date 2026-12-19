// SPDX-License-Identifier: GPL-3.0-or-later

//! Closing workspaces and quitting, as the macOS app does (AppController+Lifecycle.swift:95-127,
//! :170-210): asks before playing cues are stopped, then about each workspace's close cue, then
//! about each workspace with unsaved changes; only then runs the close cues chosen, waiting a
//! while for each to end, and closes. Cancel anywhere keeps all.

use std::time::Duration;

use eframe::egui::Context;
use openlab_core::CueId;
use openlab_core::protocol::{ErrorCode, TransportAction, WireCueState};

use super::App;
use super::questions::{Kind, Question, Reply};
use crate::client::{DocKey, Failure};
use crate::{cues, strings};

/// How long a close cue is waited for to end before the workspace closes anyway (the Mac's
/// bound): a cue that runs on must not hold the close up.
const CLOSE_CUE_WAIT: f64 = 5.0;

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
    /// The operator is being asked, or a save is running.
    waiting: bool,
    stop_playing: bool,
    /// Asked about, and whether to drop their changes.
    settled: Vec<(DocKey, bool)>,
    /// Being closed.
    closing: usize,
    /// Close cues still to be asked about, next last.
    offers: Vec<CloseCue>,
    /// Close cues to run once nothing can cancel, next last, and the one running.
    to_run: Vec<CloseCue>,
    running: Option<Running>,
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
        let mut offers: Vec<CloseCue> = left.iter().filter_map(|k| self.close_cue(*k)).collect();
        left.reverse();
        offers.reverse();
        // A workspace asked about its close cue is told there that cues play, so the playing
        // confirmation is for those that ask nothing else.
        let playing = left.iter().any(|k| {
            !offers.iter().any(|o| o.key == *k)
                && self
                    .doc(*k)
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
            offers,
            to_run: Vec::new(),
            running: None,
        });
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
                leave.waiting = false;
            }
            (Reply::Discard, _) => leave.waiting = false,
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
            leave.waiting = true;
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
            let call = self
                .client
                .transport_quiet(key, TransportAction::Start { cue });
            // A refusal is a notice; the close goes on.
            self.then(call, move |app, answer| {
                if let Err(failure) = answer {
                    let why = strings::failure(&failure);
                    app.notice(key, strings::close_cue_failed(&number, &why));
                    if let Some(leave) = &mut app.leaving {
                        leave.running = None;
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
        if self.ask_close_cue(ctx) {
            return;
        }
        let Some(leave) = &mut self.leaving else {
            return;
        };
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
        // Only now that nothing can cancel the close: a cue run for a workspace that then
        // stayed open would have gone off for nothing.
        if self.run_close_cues(ctx) {
            return;
        }
        let Some(leave) = &mut self.leaving else {
            return;
        };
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
