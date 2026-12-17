// SPDX-License-Identifier: GPL-3.0-or-later

//! The inspector: one file per tab. A tab draws from the cue and pushes edits; it keeps nothing
//! but what is being typed, which is here for all of them ([`typed`]).

pub mod basics;
mod io;
mod time_loops;
pub mod triggers;

use eframe::egui::{
    self, Align, Align2, Color32, Frame, Id, Layout, Margin, RichText, Role, ScrollArea, TextEdit,
    Ui, WidgetInfo,
};
use openlab_core::{Command, Cue, CueId, CueKind};

use super::window::{Do, View};
use crate::client::Doc;
use crate::rows::Selection;
use crate::store::Store;
use crate::{cues, strings};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Basics,
    Triggers,
    Io,
    TimeLoops,
}

/// The tabs a cue has, in order.
pub fn tabs(cue: &Cue) -> Vec<Tab> {
    let mut tabs = vec![Tab::Basics, Tab::Triggers];
    match cue.kind {
        CueKind::Audio { .. } => tabs.extend([Tab::Io, Tab::TimeLoops]),
        // Each other type's own tabs go here.
        _ => {}
    }
    tabs
}

/// The edit typed text makes, as [`cues::Field::command`].
pub type Commit = fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str>;

/// What is being typed, until it is sent.
struct Draft {
    id: Id,
    cue: CueId,
    text: String,
    commit: Commit,
    /// The pass it was last drawn in.
    pass: u64,
}

#[derive(Default)]
pub struct State {
    pub tab: Tab,
    draft: Option<Draft>,
    /// Put the caret in the notes.
    pub focus_notes: bool,
    /// The next key pressed becomes this cue's hotkey.
    pub recording: Option<CueId>,
}

impl State {
    /// Esc: what was typed is thrown away.
    pub fn cancel_typing(&mut self) {
        self.draft = None;
    }

    /// The tab beside the one shown, round the ends.
    pub fn step_tab(&mut self, doc: &Doc, selection: &Selection, next: bool) {
        let Some(cue) = selection.one().and_then(|id| doc.store.cue(id)) else {
            return;
        };
        let tabs = tabs(cue);
        let now = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        let step = if next { 1 } else { tabs.len() - 1 };
        if let Some(tab) = tabs.get((now + step) % tabs.len().max(1)) {
            self.tab = *tab;
        }
    }

    /// The cue `name` is being typed for: its field stays on it until typing ends.
    pub fn typing_for(&self, name: &'static str) -> Option<CueId> {
        let draft = self.draft.as_ref()?;
        (draft.id == field_id(draft.cue, name)).then_some(draft.cue)
    }
}

/// Sends a draft whose field is gone from the window (another cue was chosen, the tab or the
/// inspector closed): nothing typed is lost by a click elsewhere.
pub fn settle(ctx: &egui::Context, view: &mut View<'_>) {
    let pass = ctx.cumulative_pass_nr();
    if let Some(draft) = view.win.inspector.draft.take_if(|d| d.pass != pass) {
        send(view, draft);
    }
}

/// Sends what is being typed now, before something that needs it: a save, a close.
pub fn commit_now(view: &mut View<'_>) {
    if let Some(draft) = view.win.inspector.draft.take() {
        send(view, draft);
    }
    if let Some(cell) = view.win.editing.take() {
        view.commit(cell.cue, cell.field, &cell.text);
    }
}

fn send(view: &mut View<'_>, draft: Draft) {
    let Some(cue) = view.doc.store.cue(draft.cue) else {
        return;
    };
    match (draft.commit)(&view.doc.store, cue, &draft.text) {
        Ok(Some(command)) => view.edit(command),
        Ok(None) => {}
        Err(why) => view.out.push(Do::Say(why.to_owned())),
    }
}

fn field_id(cue: CueId, name: &'static str) -> Id {
    Id::unique(("typed", cue.0, name))
}

/// A text field over a value of a cue: it shows `shown`, and what is typed is sent when typing
/// ends (Enter, Tab, a click elsewhere). `name` tells its fields apart and names it to a screen
/// reader.
pub fn typed(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    name: &'static str,
    shown: &str,
    commit: Commit,
    edit: impl for<'t> FnOnce(&'t mut String) -> TextEdit<'t>,
) -> egui::Response {
    let id = field_id(cue.id, name);
    let pass = ui.ctx().cumulative_pass_nr();
    let draft = view.win.inspector.draft.as_ref();
    let mine = draft.is_some_and(|d| d.id == id);
    let mut text = match draft.filter(|d| d.id == id) {
        Some(draft) => draft.text.clone(),
        None => shown.to_owned(),
    };
    let response = ui.add(edit(&mut text).id(id));
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, true, name);
        info.current_text_value = Some(text.clone());
        info
    });
    if response.has_focus() || response.changed() || mine {
        let old = view.win.inspector.draft.replace(Draft {
            id,
            cue: cue.id,
            text,
            commit,
            pass,
        });
        if let Some(old) = old.filter(|d| d.id != id) {
            send(view, old);
        }
    }
    if response.lost_focus()
        && let Some(draft) = view.win.inspector.draft.take_if(|d| d.id == id)
    {
        send(view, draft);
    }
    response
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let doc = view.doc;
    let cue = view.win.selection.one().and_then(|id| doc.store.cue(id));
    let tabs = cue.map(tabs).unwrap_or_default();
    if !tabs.contains(&view.win.inspector.tab) && cue.is_some() {
        view.win.inspector.tab = Tab::Basics;
    }
    Frame::new()
        .fill(look.bar)
        .inner_margin(Margin::symmetric(6, 0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.set_min_height(26.0);
                for tab in &tabs {
                    let on = view.win.inspector.tab == *tab;
                    let text = RichText::new(strings::tab(*tab)).size(12.0);
                    let button = egui::Button::new(text)
                        .corner_radius(0.0)
                        .stroke(egui::Stroke::NONE)
                        .fill(if on {
                            look.window
                        } else {
                            Color32::TRANSPARENT
                        })
                        .min_size(egui::vec2(56.0, 26.0))
                        .selected(false);
                    if ui.add(button).clicked() {
                        view.win.inspector.tab = *tab;
                    }
                }
                if let Some(cue) = cue {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let title = cues::title(&doc.store, cue);
                        ui.add(
                            egui::Label::new(RichText::new(title).size(12.0).color(look.dim))
                                .truncate(),
                        );
                    });
                }
            });
        });
    let Some(cue) = cue else {
        let text = if view.win.selection.is_empty() {
            strings::INSPECT_NONE
        } else {
            strings::INSPECT_MANY
        };
        ui.add_space(24.0);
        ui.vertical_centered(|ui| ui.label(RichText::new(text).color(look.dim)));
        return;
    };
    ScrollArea::vertical()
        .id_salt(("inspector", view.win.inspector.tab))
        .auto_shrink(false)
        .content_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| match view.win.inspector.tab {
            Tab::Basics => basics::show(ui, view, cue),
            Tab::Triggers => triggers::show(ui, view, cue),
            Tab::Io => io::show(ui, view, cue),
            Tab::TimeLoops => time_loops::show(ui, view, cue),
        });
}

/// A label in the left column of a form, right-aligned in `width`.
pub fn label(ui: &mut Ui, width: f32, text: &str) {
    let colour = ui.visuals().weak_text_color();
    ui.allocate_ui_with_layout(
        egui::vec2(width, ui.spacing().interact_size.y),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.label(RichText::new(text).size(12.0).color(colour));
        },
    );
}

/// A one-line field for a time or a number.
pub fn short(text: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(text)
        .desired_width(92.0)
        .align(Align2::CENTER_CENTER)
        .margin(egui::vec2(4.0, 3.0))
}
