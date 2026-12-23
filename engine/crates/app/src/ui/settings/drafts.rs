// SPDX-License-Identifier: GPL-3.0-or-later

//! What is typed in fields and not yet committed, a text for each field. A press outside a field
//! ends its typing before another takes the caret (`ui/typing.rs`), but a screen reader gives the
//! second the caret in the pass in which, or before, the first is told that it lost it: with one
//! text for all of them the second's would take the place of the first's.

use eframe::egui::{Context, Id, Response, ViewportId};

#[derive(Default)]
pub(crate) struct Drafts(Vec<Draft>);

struct Draft {
    field: Id,
    text: String,
    /// What the model had as the text was first changed.
    was: String,
    /// The pass in which its field was last drawn.
    pass: u64,
}

/// The app's pass: every window is drawn inside the first one's, each counting passes of its own.
fn pass(ctx: &Context) -> u64 {
    ctx.cumulative_pass_nr_for(ViewportId::ROOT)
}

impl Drafts {
    fn of(&self, field: Id) -> Option<&Draft> {
        self.0.iter().find(|d| d.field == field)
    }

    /// Whether the field has the caret, or something typed in it.
    pub fn holds(&self, field: Id) -> bool {
        self.of(field).is_some()
    }

    /// What the field shows, where the model has `shown`: that too with the caret in it, unless
    /// something was typed over it.
    pub fn text(&self, field: Id, shown: &str) -> String {
        match self.of(field) {
            Some(draft) if draft.text != draft.was => draft.text.clone(),
            _ => shown.to_owned(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn drop_text(&mut self, field: Id) {
        self.0.retain(|d| d.field != field);
    }

    /// Takes in a field just drawn with `text` in it, where the model has `shown`: what was typed
    /// when its typing has ended with something else in it.
    pub fn drawn(&mut self, response: &Response, text: String, shown: &str) -> Option<String> {
        let (field, now) = (response.id, pass(&response.ctx));
        if response.has_focus() || response.changed() {
            let was = match self.of(field) {
                Some(draft) if draft.text != draft.was => draft.was.clone(),
                _ => shown.to_owned(),
            };
            // One whose field is no longer drawn (its row is gone) is never told that it ended.
            self.0
                .retain(|d| d.field != field && d.pass.saturating_add(2) >= now);
            self.0.push(Draft {
                field,
                text,
                was,
                pass: now,
            });
        } else if let Some(draft) = self.0.iter_mut().find(|d| d.field == field) {
            draft.pass = now;
        }
        if !response.lost_focus() {
            return None;
        }
        let at = self.0.iter().position(|d| d.field == field)?;
        let typed = self.0.remove(at).text;
        (typed != shown).then_some(typed)
    }
}
