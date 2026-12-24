// SPDX-License-Identifier: GPL-3.0-or-later

//! The notice for typed notes that could not be stored: why, where their text is, and a button that
//! copies it. As the Mac's it takes no keys and holds up nothing, and a question or sheet has the
//! window to itself: the notice waits under it, undrawn.
//!
//! Notes whose file cannot be written either are held here, and the file is tried again until it
//! takes them; those there was no notice of, as a show was running, get one once none is.

use std::time::Duration;

use eframe::egui::{Align2, Context, Id, vec2};
use openlab_core::CueId;

use super::{App, alarm};
use crate::client::{DocKey, Failure};
use crate::{cues, notes_keeper, strings};

pub(super) struct Notice {
    /// The workspace they were typed in, while it is open.
    key: Option<DocKey>,
    words: alarm::Shown,
    notes: String,
}

/// Notes that are in no file yet.
pub(super) struct Unkept {
    key: Option<DocKey>,
    message: String,
    notes: String,
    /// The line over them in the file.
    reason: String,
    /// They have had their notice.
    said: bool,
    /// When the file is tried again, on the app's clock.
    again: Option<f64>,
}

/// How long until the notes file is tried again.
pub const TRY_AGAIN: f64 = 5.0;
/// How far each notice stands from the one before.
const STEP: f32 = 28.0;

impl App {
    pub(super) fn notes_refused(&mut self, key: DocKey, cue: CueId, notes: String, why: &Failure) {
        let store = self.client.doc(key).map(|d| &d.store);
        let cue = store.and_then(|s| Some(cues::title(s, s.cue(cue)?)));
        let message = match cue {
            Some(cue) => strings::notes_refused(&cue, &strings::failure(why)),
            None => strings::NOTES_CUE_GONE.to_owned(),
        };
        self.notes_lost(Some(key), message, notes);
    }

    /// Notes that were not stored go in the notes file, and are said: in the footer while a show
    /// runs, else by a notice.
    pub(super) fn notes_lost(&mut self, key: Option<DocKey>, message: String, notes: String) {
        let doc = key.and_then(|key| self.client.doc(key));
        let name = doc.map_or(strings::APP_NAME, |d| d.name());
        let reason = format!("{name}: {message}");
        let file = match notes_keeper::keep(self.client.app_support(), &notes, &reason) {
            Ok(file) => Some(file.display().to_string()),
            Err(why) => {
                crate::applog::log(&format!("could not keep unsaved notes: {why}"));
                None
            }
        };
        let show = self.showing(key);
        if file.is_none() {
            self.notes_unkept.push(Unkept {
                key,
                message: message.clone(),
                notes: notes.clone(),
                reason,
                said: show.is_none(),
                again: None,
            });
        }
        if let Some(show) = show {
            let held = || strings::notes_held(&message);
            self.notice(show, file.map_or_else(held, |f| strings::notes_kept_in(&f)));
            return;
        }
        let text = file.map_or(message.clone(), |f| strings::notes_kept(&message, &f));
        self.say_unstored(key, text, notes);
    }

    fn say_unstored(&mut self, key: Option<DocKey>, text: String, notes: String) {
        self.notes_notices.push(Notice {
            key,
            words: alarm::Shown {
                headline: strings::NOTES_NOT_SAVED.to_owned(),
                text,
            },
            notes,
        });
    }

    /// A workspace of this computer in Show Mode: this one, else any. Another computer's puts no
    /// notice away here.
    fn showing(&self, key: Option<DocKey>) -> Option<DocKey> {
        let showing = |d: &&crate::client::Doc| d.show_mode() && !d.is_remote();
        let own = key.and_then(|key| self.client.doc(key)).filter(showing);
        own.or(self.client.docs().iter().find(showing))
            .map(|d| d.key)
    }

    /// Tries the file again for the notes it did not take.
    pub(super) fn keep_notes_again(&mut self, ctx: &Context) {
        if self.notes_unkept.is_empty() {
            return;
        }
        let now = ctx.input(|i| i.time);
        for mut held in std::mem::take(&mut self.notes_unkept) {
            let show = self.showing(held.key);
            if now >= *held.again.get_or_insert(now + TRY_AGAIN) {
                let support = self.client.app_support();
                if let Ok(file) = notes_keeper::keep(support, &held.notes, &held.reason) {
                    let first = self.windows.first().map(|w| w.key);
                    let own = held.key.filter(|k| self.client.doc(*k).is_some());
                    if let Some(key) = show.or(own).or(first) {
                        let file = file.display().to_string();
                        self.notice(key, strings::notes_kept_in(&file));
                    }
                    continue;
                }
                held.again = Some(now + TRY_AGAIN);
            }
            if !held.said && show.is_none() {
                held.said = true;
                self.say_unstored(held.key, held.message.clone(), held.notes.clone());
            }
            self.notes_unkept.push(held);
        }
        if !self.notes_unkept.is_empty() {
            ctx.request_repaint_after(Duration::from_secs_f64(TRY_AGAIN));
        }
    }

    /// The app ends: the last try.
    pub(super) fn keep_notes_at_exit(&mut self) {
        for held in std::mem::take(&mut self.notes_unkept) {
            let support = self.client.app_support();
            if let Err(why) = notes_keeper::keep(support, &held.notes, &held.reason) {
                crate::applog::log(&format!("unsaved notes were lost at the end: {why}"));
            }
        }
    }

    /// Draws a window's notices; those of a workspace that is gone are the first window's.
    pub(super) fn show_notes_notices(&mut self, ctx: &Context, window: Option<DocKey>) {
        if self.question_over(window).is_some() {
            return;
        }
        let first = self.windows.first().map(|w| w.key);
        let mut at = 0;
        self.notes_notices.retain(|notice| {
            let open = notice.key.filter(|k| self.client.doc(*k).is_some());
            if open.or(first) != window {
                return true;
            }
            let step = STEP * at as f32;
            at += 1;
            let place = (Align2::CENTER_TOP, vec2(step, 60.0 + step));
            let id = Id::unique(("notes notice", at));
            let buttons = [strings::DISMISS, strings::NOTES_COPY];
            let clicked = alarm::card(ctx, id, place, &notice.words, &buttons);
            if clicked == Some(1) {
                ctx.copy_text(notice.notes.clone());
            }
            clicked.is_none()
        });
    }
}
