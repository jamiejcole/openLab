// SPDX-License-Identifier: GPL-3.0-or-later

//! A field of words with styles: a cue's notes, wherever they are shown, and a Text cue's words.
//! What egui's own text edit does to the words is done to their styles too ([`Edited`]). Its undo
//! holds words alone, so it is off here: the notes have steps of their own while they are typed
//! in, and a Text cue's are the workspace's, as on the Mac.

use std::sync::Arc;

use eframe::egui::{
    Event, Galley, Id, Key, Response, TextBuffer, TextEdit, Ui, accesskit,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};

use super::{Chosen, Commit, Field, typed_words};
use crate::cues;
use crate::styled::{Edited, Words};
use crate::ui::actions::Action;
use crate::ui::styled_text::Draw;
use crate::ui::window::{Do, View};
use openlab_core::{Command, Cue, CueKind, CueProperty};

/// Whose words they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    Notes,
    /// A Text cue's.
    Cue,
}

impl Of {
    fn read(self, cue: &Cue) -> Words {
        match (self, &cue.kind) {
            (Self::Notes, _) => Words::new(cue.notes.as_str(), &cue.notes_runs),
            (Self::Cue, CueKind::Text { style, .. }) => {
                Words::new(style.text.as_str(), &style.runs)
            }
            (Self::Cue, _) => Words::default(),
        }
    }

    /// The edit that gives `cue` these words, whatever it has.
    pub(super) fn command(self, cue: &Cue, words: &Words) -> Option<Command> {
        let property = match self {
            Self::Notes => CueProperty::Notes {
                value: words.text.clone(),
                runs: words.runs.clone(),
            },
            Self::Cue => {
                let mut value = serde_json::Map::new();
                value.insert("text".to_owned(), words.text.as_str().into());
                value.insert("runs".to_owned(), serde_json::to_value(&words.runs).ok()?);
                CueProperty::KindFields { value }
            }
        };
        Some(cues::set(cue.id, property))
    }

    /// The edit of what was typed; none where the cue has the words already.
    fn commit(self) -> Commit {
        Box::new(move |_, cue, typed| {
            let now = self.read(cue);
            let words = typed.on(&now);
            Ok((words != now).then(|| self.command(cue, &words)).flatten())
        })
    }
}

/// The words of the chosen cues in a field that `add` draws. Words alike in other styles are
/// shown plain, and typing in them leaves each cue its own.
pub(super) fn field(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    of: Of,
    draw: &Draw,
    add: impl FnOnce(&mut Ui, TextEdit<'_>, Id, bool) -> Response,
) -> Response {
    // With the edits the engine has not answered: a field gone back to at once is typed into as
    // it was left.
    let words: Vec<Words> = chosen
        .iter()
        .map(|cue| of.read(&view.win.sent.cue(view.out, cue)))
        .collect();
    let first = words.first().cloned().unwrap_or_default();
    let mixed = words.iter().any(|w| w.text != first.text);
    let apart = !mixed && words.iter().any(|w| w.runs != first.runs);
    let field = Field {
        name,
        now: match (mixed, apart) {
            (true, _) => Words::default(),
            (_, true) => Words::new(first.text, &[]),
            _ => first,
        },
        apart,
    };
    typed_words(
        ui,
        view,
        chosen,
        field,
        of.commit(),
        |ui, view, typing, id| {
            edit(ui, view, typing, id, of, draw, |ui, edit| {
                add(ui, edit, id, mixed)
            })
        },
    )
}

fn edit(
    ui: &mut Ui,
    view: &mut View<'_>,
    typing: &mut Edited,
    id: Id,
    of: Of,
    draw: &Draw,
    add: impl FnOnce(&mut Ui, TextEdit<'_>) -> Response,
) -> Response {
    let ctx = ui.ctx().clone();
    let undo = if ui.memory(|m| m.has_focus(id)) {
        take_undo(ui)
    } else {
        Vec::new()
    };
    if ui.input(|i| i.events.iter().any(|e| sets_text(e, id))) {
        typing.expect_whole();
    }
    let (before, after): (Vec<_>, Vec<_>) = undo.into_iter().partition(|(_, first)| *first);
    let mut take = |typing: &mut Edited, steps: Vec<(bool, bool)>| {
        for (back, _) in &steps {
            match of {
                Of::Cue => view.act(if *back { Action::Undo } else { Action::Redo }),
                Of::Notes => {
                    if let Some(at) = typing.step(*back) {
                        select(&ctx, id, at.start, at.end);
                    }
                }
            }
        }
        !steps.is_empty()
    };
    take(typing, before);
    if let Some(mut state) = TextEditState::load(ui.ctx(), id) {
        state.clear_undoer();
        state.store(ui.ctx(), id);
    }
    // What this frame's input makes of the words is drawn at once, with their styles as the
    // comparison has them; the next frame has them as they are.
    let was = typing.words().clone();
    let mut layouter = |ui: &Ui, text: &dyn TextBuffer, wrap: f32| -> Arc<Galley> {
        if text.as_str() == was.text {
            draw.galley(ui, &was, wrap)
        } else {
            draw.galley(ui, &was.retyped(text.as_str()), wrap)
        }
    };
    let field = TextEdit::multiline(typing).id(id).layouter(&mut layouter);
    let mut response = add(ui, field);
    typing.settle();
    if take(typing, after) {
        response.mark_changed();
        ui.ctx().request_repaint();
    } else if let Some(at) = selection(ui.ctx(), id)
        && response.has_focus()
    {
        typing.caret(at);
    }
    if typing.take_full() {
        view.out
            .push(Do::Refuse(crate::strings::TOO_MANY_STYLES.to_owned()));
    }
    response
}

/// The caret or the selection of the field, in characters.
pub(super) fn selection(ctx: &eframe::egui::Context, id: Id) -> Option<std::ops::Range<usize>> {
    let range = TextEditState::load(ctx, id)?.cursor.char_range()?;
    let [from, to] = range.sorted_cursors();
    Some(from.index.0..to.index.0)
}

pub(super) fn select(ctx: &eframe::egui::Context, id: Id, from: usize, to: usize) {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let at = |char: usize| CCursor::new(char);
    state
        .cursor
        .set_char_range(Some(CCursorRange::two(at(from), at(to))));
    state.store(ctx, id);
}

/// Undo and Redo by their keys, taken from egui: whether each is Undo, and whether it came
/// before anything typed in this frame.
fn take_undo(ui: &mut Ui) -> Vec<(bool, bool)> {
    let mut taken = Vec::new();
    ui.input_mut(|i| {
        let mut first = true;
        i.events.retain(|event| {
            let undo = match event {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.command && !modifiers.alt => match key {
                    Key::Z => Some(!modifiers.shift),
                    Key::Y if !modifiers.shift => Some(false),
                    _ => None,
                },
                _ => None,
            };
            if let Some(back) = undo {
                taken.push((back, first));
                return false;
            }
            let types = matches!(
                event,
                Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Key { pressed: true, .. }
            );
            first &= !types;
            true
        });
    });
    taken
}

/// A screen reader sets the whole text of the field.
fn sets_text(event: &Event, id: Id) -> bool {
    matches!(event, Event::AccessKitActionRequest(request)
        if request.action == accesskit::Action::SetValue
            && request.target_node == id.accesskit_id())
}
