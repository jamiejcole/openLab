// SPDX-License-Identifier: GPL-3.0-or-later

//! A field of words with styles: a cue's notes, wherever they are shown, and a Text cue's words.
//! What egui's own text edit does to the words is done to their styles too ([`Edited`]). Its undo
//! holds words alone, so it is off here: the notes have steps of their own while they are typed
//! in, and a Text cue's are the workspace's, as on the Mac.

use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{
    Context, Event, Galley, Id, Key, Response, TextBuffer, TextEdit, Ui, ViewportCommand,
    accesskit,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};

use super::{Chosen, Commit, Draft, Field, State, pass_of, typed_words};
use crate::cues;
use crate::styled::{Base, Edited, Words};
use crate::ui::actions::Action;
use crate::ui::format::{self, Ask, Done, Format, Of, Target};
use crate::ui::styled_text::Draw;
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::{Do, View};
use openlab_core::{Command, Cue, CueKind, CueProperty, TextRun};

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
            edit(ui, view, chosen, typing, id, of, draw, |ui, edit| {
                add(ui, edit, id, mixed)
            })
        },
    )
}

/// The styled words typed in last, and what Edit > Format needs of them.
pub(super) struct Styled {
    id: Id,
    of: Of,
    /// The words with their steps, once their field gave up the keys.
    left: Option<Edited>,
    /// The caret or the selection as the field last had the keys, in characters.
    selected: Range<usize>,
    /// The field has the keys; and the pass it was last drawn in.
    focused: bool,
    pass: u64,
    /// The style there, whole.
    style: TextRun,
    /// Names the edits made from when the operator went to the field: one undo step.
    visit: String,
}

impl State {
    /// The words of `field` are styled and still there: whose, and whether any are selected.
    pub fn format_of(&self, ctx: &Context, field: Id) -> Option<(Of, bool)> {
        let styled = self.styled_shown(ctx).filter(|s| s.id == field)?;
        Some((styled.of, !styled.selected.is_empty()))
    }

    fn styled_shown(&self, ctx: &Context) -> Option<&Styled> {
        let pass = pass_of(ctx);
        let styled = self.styled.as_ref();
        styled.filter(|s| s.pass.saturating_add(1) >= pass)
    }

    /// The style of the words typed in now, for the windows of fonts and colours. Drawn inside
    /// the workspace window, a press in them ends the typing: the words left last are meant.
    pub fn format_style(&self, ctx: &Context) -> Option<&TextRun> {
        let styled = self.styled_shown(ctx)?;
        (styled.focused || ctx.embed_viewports()).then_some(&styled.style)
    }

    /// Asks it of the words typed in.
    pub fn ask_format(&mut self, asks: Vec<Ask>) {
        if let Some((id, pass)) = self.styled.as_ref().map(|s| (s.id, s.pass)) {
            self.asks.extend(asks.into_iter().map(|ask| Asked {
                field: id,
                ask,
                pass,
                waited: false,
            }));
        }
    }

    pub fn ask_format_in(&mut self, field: Id, ask: Ask) {
        if self.styled.as_ref().is_some_and(|s| s.id == field) {
            self.ask_format(vec![ask]);
        }
    }

    pub(super) fn visit(&self, field: Id) -> Option<String> {
        let styled = self.styled.as_ref().filter(|s| s.id == field)?;
        Some(styled.visit.clone())
    }

    /// The field of `draft` gave up the keys: its words wait for a menu's item to give them back.
    pub(super) fn leave_words(&mut self, draft: &Draft) {
        if let Some(styled) = self.styled.as_mut().filter(|s| s.id == draft.id) {
            styled.left = Some(draft.text.clone());
        }
    }
}

/// What was asked of a field, and the pass it was asked in.
pub(super) struct Asked {
    field: Id,
    ask: Ask,
    pass: u64,
    /// Put off until the fonts are read: only a field that still has the keys then does it.
    waited: bool,
}

/// A key press taken from egui.
enum Taken {
    /// Undo, or Redo.
    Step(bool),
    Format(Format),
}

#[allow(clippy::too_many_arguments)]
fn edit(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    typing: &mut Edited,
    id: Id,
    of: Of,
    draw: &Draw,
    add: impl FnOnce(&mut Ui, TextEdit<'_>) -> Response,
) -> Response {
    let ctx = ui.ctx().clone();
    let cue = view.win.sent.cue(view.out, chosen.first()).into_owned();
    let base = format::base(of, &cue);
    let pass = pass_of(&ctx);
    view.win.inspector.styled_step = None;
    let asks = asked(view, id, pass, ui.memory(|m| m.has_focus(id)));
    let asks = if ui.is_enabled() { asks } else { Vec::new() };
    let mut changed = false;
    if !asks.is_empty() {
        // As it was left: its selection and its steps are there again.
        if !ui.memory(|m| m.has_focus(id)) {
            ui.memory_mut(|m| m.request_focus(id));
            if let Some(styled) = view.win.inspector.styled.as_mut().filter(|s| s.id == id) {
                select(&ctx, id, styled.selected.start, styled.selected.end);
                styled.focused = true;
                if let Some(left) = styled.left.take_if(|left| left.words() == typing.words()) {
                    *typing = left;
                }
            }
        }
        for ask in asks {
            changed |= do_ask(ui, view, typing, id, of, &cue, ask);
        }
    }
    let typed_in = ui.memory(|m| m.has_focus(id));
    let taken = if typed_in { take_keys(ui) } else { Vec::new() };
    if typed_in {
        copy_and_paste(ui, typing, id, &base);
    }
    if ui.input(|i| i.events.iter().any(|e| sets_text(e, id))) {
        typing.expect_whole();
    }
    let (before, after): (Vec<_>, Vec<_>) = taken.into_iter().partition(|(_, first)| *first);
    let mut take = |ui: &Ui, typing: &mut Edited, taken: Vec<(Taken, bool)>| {
        let mut changed = false;
        for (what, _) in taken {
            match (what, of) {
                (Taken::Step(back), Of::Cue) => {
                    view.act(if back { Action::Undo } else { Action::Redo });
                }
                (Taken::Step(back), Of::Notes) => {
                    if let Some(at) = typing.step(back) {
                        select(&ctx, id, at.start, at.end);
                        changed = true;
                    }
                }
                (Taken::Format(item), _) => {
                    changed |= do_ask(ui, view, typing, id, of, &cue, Ask::Item(item));
                }
            }
        }
        changed
    };
    changed |= take(ui, typing, before);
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
    let late = take(ui, typing, after);
    if late {
        ui.ctx().request_repaint();
    } else if let Some(at) = selection(ui.ctx(), id)
        && response.has_focus()
    {
        typing.caret(at);
    }
    if response.changed() {
        // Typed as well: a step of the typing.
        view.win.inspector.styled_step = None;
    }
    if changed || late {
        response.mark_changed();
    }
    if typing.take_full() {
        view.out
            .push(Do::Refuse(crate::strings::TOO_MANY_STYLES.to_owned()));
    }
    note(ui, view, typing, id, of, &cue, response.has_focus());
    response
}

/// What was asked of `field`, taken; what was asked of one no longer drawn is let go.
fn asked(view: &mut View<'_>, field: Id, pass: u64, typed_in: bool) -> Vec<Ask> {
    let asks = &mut view.win.inspector.asks;
    asks.retain(|a| a.field == field || a.pass.saturating_add(3) >= pass);
    let mine = asks.extract_if(.., |a| a.field == field);
    let mine = mine.filter(|a| typed_in || !a.waited);
    mine.map(|a| a.ask).collect()
}

/// Does one ask; whether the words changed.
fn do_ask(
    ui: &Ui,
    view: &mut View<'_>,
    typing: &mut Edited,
    id: Id,
    of: Of,
    cue: &Cue,
    ask: Ask,
) -> bool {
    let ctx = ui.ctx();
    match ask {
        Ask::Item(Format::ShowFonts) => {
            view.win.inspector.panels.fonts = true;
            tool_window::front(ctx, view.win.key.0, Which::of(Tool::Fonts));
            return false;
        }
        Ask::Item(Format::ShowColours) => {
            view.win.inspector.panels.colours = true;
            tool_window::front(ctx, view.win.key.0, Which::of(Tool::Colours));
            return false;
        }
        Ask::Done => {
            if !ctx.embed_viewports() {
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            return false;
        }
        _ => {}
    }
    // The edits made just before are of the cue too.
    let cue = view.win.sent.cue(view.out, cue).into_owned();
    let selected = selection(ctx, id).unwrap_or_default();
    let mut target = Target {
        of,
        typing,
        selected: selected.clone(),
        cue: &cue,
    };
    match format::carry_out(ctx, &mut target, &ask) {
        Done::Words(join) => {
            view.win.inspector.styled_step = Some(join);
            true
        }
        Done::Cue(command, join) => {
            let join = join.map(|name| format!("{name}:{}", cue.id.0.as_u128()));
            view.out.push(Do::Edit(*command, join));
            false
        }
        Done::Later => {
            let pass = pass_of(ctx);
            view.win.inspector.asks.push(Asked {
                field: id,
                ask,
                pass,
                waited: true,
            });
            false
        }
        Done::Nothing => false,
    }
}

/// Notes what Edit > Format and its windows need of the words as they are now.
fn note(
    ui: &Ui,
    view: &mut View<'_>,
    typing: &mut Edited,
    id: Id,
    of: Of,
    cue: &Cue,
    focused: bool,
) {
    let pass = pass_of(ui.ctx());
    let state = &mut view.win.inspector;
    let same = state.styled.as_ref().is_some_and(|s| s.id == id);
    if !focused {
        if let Some(styled) = state.styled.as_mut().filter(|_| same) {
            (styled.focused, styled.pass) = (false, pass);
        }
        return;
    }
    let selected = selection(ui.ctx(), id).unwrap_or_default();
    let style = Target {
        of,
        typing,
        selected: selected.clone(),
        cue,
    }
    .style();
    // A field gone to anew, not given back its keys by a menu's item.
    let visit = match state.styled.take_if(|s| s.id == id && s.focused) {
        Some(styled) => styled.visit,
        None => format!("notes:{}", uuid::Uuid::new_v4()),
    };
    state.styled = Some(Styled {
        id,
        of,
        left: None,
        selected,
        focused,
        pass,
        style,
        visit,
    });
}

/// Remembers what a Copy takes with its styles, and gives a paste of the same words theirs.
fn copy_and_paste(ui: &Ui, typing: &mut Edited, id: Id, base: &Base) {
    let ctx = ui.ctx();
    let (copies, pasted) = ui.input(|i| {
        let copies = i
            .events
            .iter()
            .any(|e| matches!(e, Event::Copy | Event::Cut));
        let pasted = i.events.iter().find_map(|e| match e {
            Event::Paste(text) => Some(text.clone()),
            _ => None,
        });
        (copies, pasted)
    });
    if copies && let Some(at) = selection(ctx, id).filter(|at| !at.is_empty()) {
        let words = typing.words();
        let piece = words.piece(words.unit_of(at.start), words.unit_of(at.end));
        format::took(ctx, piece, base.clone());
    }
    if let Some(text) = pasted {
        let plain = format::pastes_plain(ctx);
        typing.paste = format::taken(ctx, &text, base).filter(|_| !plain);
    }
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

/// Undo, Redo and the keys of Edit > Format, taken from egui: each, and whether it came before
/// anything typed in this frame.
fn take_keys(ui: &mut Ui) -> Vec<(Taken, bool)> {
    let mut taken = Vec::new();
    ui.input_mut(|i| {
        // Where the keyboard types a character with Ctrl and Alt (AltGr), it is typed.
        let types = i.events.iter().any(|e| matches!(e, Event::Text(_)));
        let mut first = true;
        i.events.retain(|event| {
            let step = match event {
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
            let what = step.map(Taken::Step).or_else(|| {
                let alt = matches!(event, Event::Key { modifiers, .. } if modifiers.alt);
                let format = format::pressed(event).filter(|_| !(alt && types));
                format.map(Taken::Format)
            });
            if let Some(what) = what {
                taken.push((what, first));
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
