// SPDX-License-Identifier: GPL-3.0-or-later

//! The notice for typed notes that could not be stored: why, where their text is, and a button that
//! copies it. As the Mac's it takes no keys and holds up nothing.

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
        let file = notes_keeper::keep(self.client.app_support(), &notes, &reason);
        let file = file.map(|f| f.display().to_string());
        let showing = |d: &&crate::client::Doc| d.show_mode();
        let showing = doc
            .filter(showing)
            .or(self.client.docs().iter().find(showing));
        if let Some(show) = showing.map(|d| d.key) {
            self.notice(show, file.map_or(message, |f| strings::notes_kept_in(&f)));
            return;
        }
        let text = file.map_or(message.clone(), |f| strings::notes_kept(&message, &f));
        self.notes_notices.push(Notice {
            key,
            words: alarm::Shown {
                headline: strings::NOTES_NOT_SAVED.to_owned(),
                text,
            },
            notes,
        });
    }

    /// Draws a window's notices; those of a workspace that is gone are the first window's.
    pub(super) fn show_notes_notices(&mut self, ctx: &Context, window: Option<DocKey>) {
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
