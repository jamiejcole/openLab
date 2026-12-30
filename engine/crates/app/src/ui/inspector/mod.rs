// SPDX-License-Identifier: GPL-3.0-or-later

//! The inspector: one file per tab. A tab draws from the cues it is given and pushes edits; it
//! keeps nothing but what is being typed, which is here for all of them ([`typed`]). With several
//! cues selected a tab shows what they share, and an edit is made to each of them as one undo
//! step.

pub mod basics;
mod controls;
pub mod effects;
mod fade;
mod fade_geometry;
mod fade_path;
pub mod fade_rate;
mod geometry;
mod io;
mod levels;
mod list;
mod mic;
mod midi;
mod network;
mod network_fade;
mod playlist;
mod scrub;
mod text;
mod time_loops;
mod timecode;
pub mod triggers;
pub mod video_fx;
mod words;

use std::collections::HashMap;

use eframe::egui::{
    self, Align, Frame, Id, Margin, RichText, Role, ScrollArea, TextEdit, Ui, WidgetInfo,
};
use openlab_core::{Command, Cue, CueId, CueKind, CueListId, GroupMode};

pub use text::well;

use super::controls::{self as ctl, Size};
use super::keys;
use super::theme::{self, Look};
use super::tool_window::{self, Spec, Tool, Which};
use super::window::{Do, View};
use crate::client::{Doc, DocKey};
use crate::rows::Selection;
use crate::store::Store;
use crate::styled::{Edited, Words};
use crate::ui::format::{Of, Panels};
use crate::ui::styled_text::Draw;
use crate::{cues, lists, strings};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Basics,
    Triggers,
    Io,
    TimeLoops,
    Geometry,
    Text,
    FadeGeometry,
    Mode,
    Playlist,
    LoadTime,
    NewTarget,
    Devamp,
    Network,
    Midi,
    Timecode,
    Levels,
    Trim,
    Curve,
    FadeLevels,
    AudioFx,
    VideoFx,
}

impl Tab {
    /// It lays itself out to the height of the inspector, and scrolls itself.
    fn fills(self) -> bool {
        matches!(
            self,
            Self::Levels
                | Self::Trim
                | Self::FadeLevels
                | Self::Curve
                | Self::TimeLoops
                | Self::Geometry
                | Self::Text
                | Self::Network
                | Self::FadeGeometry
                | Self::Playlist
                | Self::AudioFx
                | Self::VideoFx
        )
    }
}

/// The cues a tab shows and edits: one, or all of those selected.
#[derive(Clone, Copy)]
pub struct Chosen<'a> {
    first: &'a Cue,
    all: &'a [&'a Cue],
    /// Tells one set of cues from another.
    key: u128,
}

impl<'a> Chosen<'a> {
    pub fn one(cue: &'a &'a Cue) -> Self {
        Self {
            first: cue,
            all: std::slice::from_ref(cue),
            key: cue.id.0.as_u128(),
        }
    }

    /// `None` for no cues.
    pub fn new(all: &'a [&'a Cue]) -> Option<Self> {
        let first = *all.first()?;
        let key = match all {
            [one] => one.id.0.as_u128(),
            _ => Id::unique(("cues", all.iter().map(|c| c.id.0).collect::<Vec<_>>()))
                .value()
                .into(),
        };
        Some(Self { first, all, key })
    }

    /// The cue to show where they differ.
    pub fn first(self) -> &'a Cue {
        self.first
    }

    pub fn iter(self) -> impl Iterator<Item = &'a Cue> {
        self.all.iter().copied()
    }

    pub fn all(self) -> &'a [&'a Cue] {
        self.all
    }

    pub fn many(self) -> bool {
        self.all.len() > 1
    }

    /// What `read` gives for every cue, if it is the same for all.
    pub fn same<T: PartialEq>(self, read: impl Fn(&Cue) -> T) -> Option<T> {
        let first = read(self.first);
        self.all
            .iter()
            .skip(1)
            .all(|c| read(c) == first)
            .then_some(first)
    }
}

/// A group in the playlist mode.
pub fn is_playlist(cue: &Cue) -> bool {
    matches!(
        cue.kind,
        CueKind::Group {
            mode: GroupMode::Playlist { .. },
            ..
        }
    )
}

/// The tabs the chosen cues have, in order.
pub fn tabs(store: &Store, chosen: Chosen<'_>) -> Vec<Tab> {
    let mut tabs = vec![Tab::Basics, Tab::Triggers];
    match chosen.first().kind {
        _ if chosen.same(|c| c.kind.type_name()).is_none() => {}
        CueKind::Audio { .. } if chosen.many() => {
            tabs.extend([Tab::Io, Tab::TimeLoops, Tab::Levels]);
        }
        CueKind::Audio { .. } => tabs.extend([
            Tab::Io,
            Tab::TimeLoops,
            Tab::Levels,
            Tab::Trim,
            Tab::AudioFx,
        ]),
        // As an Audio cue's, less QLab's Objects, which openLab's Audio cue lacks too; several
        // show the common tabs only, as the Mac's.
        CueKind::Mic { .. } if !chosen.many() => {
            tabs.extend([Tab::Io, Tab::Levels, Tab::Trim, Tab::AudioFx])
        }
        CueKind::Fade { .. } if !chosen.many() => {
            let sides = chosen.same(levels::fade_side);
            let sounds = |c: &Cue| match c.kind {
                CueKind::Fade {
                    target: Some(id), ..
                } => store.cue(id).is_none_or(|t| match t.kind {
                    CueKind::Video { .. } => levels::sounds(store, t),
                    CueKind::Text { .. } => false,
                    _ => true,
                }),
                _ => true,
            };
            tabs.push(Tab::Curve);
            if sides.is_some() && chosen.iter().all(sounds) {
                tabs.push(Tab::FadeLevels);
            }
            if chosen.iter().all(|c| fade_geometry::shown(store, c)) {
                tabs.push(Tab::FadeGeometry);
            }
            if chosen.iter().all(|c| fade_rate::shown(store, c)) {
                tabs.push(Tab::AudioFx);
            }
            if chosen.iter().all(|c| video_fx::shown(store, c)) {
                tabs.push(Tab::VideoFx);
            }
        }
        CueKind::Video { .. } => {
            tabs.push(Tab::Io);
            if !chosen.many() {
                tabs.push(Tab::Geometry);
            }
            tabs.push(Tab::TimeLoops);
            // A movie with sound has its levels too.
            if chosen.iter().all(|c| levels::sounds(store, c)) {
                tabs.push(Tab::Levels);
                if !chosen.many() {
                    tabs.extend([Tab::Trim, Tab::AudioFx]);
                }
            }
            if !chosen.many() {
                tabs.push(Tab::VideoFx);
            }
        }
        CueKind::Text { .. } if !chosen.many() => {
            tabs.extend([Tab::Io, Tab::Geometry, Tab::Text, Tab::VideoFx])
        }
        CueKind::Group { .. } => {
            tabs.push(Tab::Mode);
            if chosen.iter().all(is_playlist) {
                tabs.push(Tab::Playlist);
            }
        }
        CueKind::Load { .. } => tabs.push(Tab::LoadTime),
        CueKind::Target { .. } => tabs.push(Tab::NewTarget),
        CueKind::Devamp { .. } => tabs.push(Tab::Devamp),
        CueKind::Network { .. } => tabs.push(Tab::Network),
        CueKind::Midi { .. } if !chosen.many() => tabs.push(Tab::Midi),
        // Several keep their own times and channels.
        CueKind::Timecode { .. } if !chosen.many() => tabs.push(Tab::Timecode),
        _ => {}
    }
    tabs
}

/// The one Fade the workspace window's inspector shows, free to edit, if `can` be done with it.
fn shown_fade(view: &View<'_>, can: fn(&Store, &Cue) -> bool) -> Option<Cue> {
    // A list window's cues are not the inspector's.
    if view.doc.edit_locked() || view.win.acting_in.is_some() || view.win.inspected_list().is_some()
    {
        return None;
    }
    let cue = view.doc.store.cue(view.win.selection.one()?)?;
    can(&view.doc.store, cue).then(|| cue.clone())
}

/// Tools > Take Levels from Target and Take Geometry from Target: the Fade's own buttons.
pub fn takes_levels(view: &View<'_>) -> bool {
    shown_fade(view, levels::can_take).is_some()
}

pub fn takes_geometry(view: &View<'_>) -> bool {
    shown_fade(view, |store, cue| {
        fade_geometry::target(store, cue).is_some()
    })
    .is_some()
}

pub fn take_levels(view: &mut View<'_>) {
    if let Some(cue) = shown_fade(view, levels::can_take) {
        levels::take(view, &cue);
    }
}

pub fn take_geometry(view: &mut View<'_>) {
    if let Some(cue) = shown_fade(view, |store, cue| {
        fade_geometry::target(store, cue).is_some()
    }) {
        fade_geometry::take(view, Chosen::one(&&cue));
    }
}

/// What is being typed, until it is sent.
struct Draft {
    id: Id,
    cues: Vec<CueId>,
    /// What the field held when typing began: text left as it was is not sent.
    shown: Words,
    text: Edited,
    /// The cues' styles differ and none is shown: words typed are put in each cue's own.
    apart: bool,
    /// What was sent of it as it was typed, for a field whose every change is an edit.
    sent: Option<Words>,
    commit: Commit,
    /// The pass it was last drawn in.
    pass: u64,
    /// Typed into a type's template (the settings' Cue Templates), not a cue on the list.
    template: Option<Template>,
    /// Esc ends the typing and sends what was typed (a Text cue's words, which on the Mac are
    /// each an edit as they are typed, and the notes beside GO, which its Esc keeps); else it
    /// drops it.
    kept: bool,
    /// A cue's notes: what cannot be stored of them is kept in a file.
    notes: bool,
}

/// A type's template as the inspector's tabs show it on the settings' Cue Templates page: a cue
/// under a fixed id that no cue on a list has, whose edits are made template edits.
#[derive(Clone, Debug)]
pub struct Template {
    pub kind: &'static str,
    pub cue: Cue,
    /// The workspace has it; else the first edit stores it.
    pub stored: bool,
}

impl Template {
    /// What `command`, made by a tab for the template's cue, is as a template edit: none for one
    /// that is not about that cue alone.
    pub fn edit(&self, command: Command) -> Option<Command> {
        let edit = self.rewrite(command)?;
        if self.stored {
            return Some(edit);
        }
        let store = Command::SetCueTemplate {
            kind: self.kind.to_owned(),
            template: Some(Box::new(self.cue.clone())),
        };
        Some(Command::Transaction {
            commands: vec![store, edit],
        })
    }

    fn rewrite(&self, command: Command) -> Option<Command> {
        match command {
            Command::SetCueProperty { id, property } if id == self.cue.id => {
                Some(Command::SetCueTemplateProperty {
                    kind: self.kind.to_owned(),
                    property,
                })
            }
            Command::Transaction { commands } => {
                let commands = commands.into_iter().map(|c| self.rewrite(c));
                let commands = commands.collect::<Option<Vec<_>>>()?;
                Some(Command::Transaction { commands })
            }
            _ => None,
        }
    }
}

/// Draws one tab of a type's template, its edits made template edits.
pub fn template_tab(ui: &mut Ui, view: &mut View<'_>, tab: Tab, template: &Template) {
    let from = view.out.len();
    view.win.inspector.template = Some(template.clone());
    let cue = &template.cue;
    let refs = [cue];
    if let Some(chosen) = Chosen::new(&refs) {
        ScrollArea::vertical()
            .id_salt(("template", tab))
            .auto_shrink(false)
            .content_margin(TAB_MARGIN)
            .show(ui, |ui| match tab {
                Tab::Triggers => triggers::show(ui, view, chosen),
                Tab::Mode => controls::mode(ui, view, chosen),
                Tab::Playlist => playlist::show(ui, view, chosen),
                _ => {}
            });
    }
    view.win.inspector.template = None;
    let made: Vec<Do> = view.out.drain(from..).collect();
    for done in made {
        match done {
            Do::Edit(command, _) => {
                if let Some(edit) = template.edit(command) {
                    view.out.push(Do::Settings(edit));
                }
            }
            other => view.out.push(other),
        }
    }
}

/// The notes of a type's template, filling `ui`: a cue's notes, whose edits are made template edits.
pub fn template_notes(ui: &mut Ui, view: &mut View<'_>, name: &str, template: &Template) {
    let refs = [&template.cue];
    let Some(chosen) = Chosen::new(&refs) else {
        return;
    };
    view.win.inspector.template = Some(template.clone());
    let size = ui.available_size();
    let ink = view.look.label;
    let draw = Draw::notes(Size::Regular.font(), ink);
    words::field(
        ui,
        view,
        chosen,
        name,
        Of::Notes,
        &draw,
        |ui, edit, id, _| {
            let edit = edit
                .frame(Frame::NONE)
                .font(ctl::font(Size::Regular))
                .margin(egui::Vec2::ZERO);
            notes_keys(ui, id, edit, |ui, edit| ui.add_sized(size, edit))
        },
    );
    view.win.inspector.template = None;
}

/// The edit typed text makes to one cue, as [`cues::Field::command`].
type Commit = Box<dyn Fn(&Store, &Cue, Typed<'_>) -> Result<Option<Command>, &'static str>>;

/// What was typed: the words and their styles, and whether the cues' styles were apart.
#[derive(Clone, Copy, Debug)]
pub struct Typed<'a> {
    pub words: &'a Words,
    pub apart: bool,
}

impl Typed<'_> {
    /// The words as `cue` has them: its own styles kept where it had others than the rest.
    pub fn on(self, now: &Words) -> Words {
        if self.apart && self.words.runs.is_empty() {
            now.retyped(&self.words.text)
        } else {
            self.words.clone()
        }
    }
}

#[derive(Default)]
pub struct State {
    /// The workspace window's key, which its fields' ids hold.
    owner: u64,
    /// The tab shown: the one last chosen for this type of cue, if the cue has it.
    tab: Tab,
    chosen: HashMap<&'static str, Tab>,
    kind: &'static str,
    draft: Option<Draft>,
    /// The styled words typed in last, for Edit > Format and its windows.
    styled: Option<words::Styled>,
    /// What Edit > Format asked of a field, done as it is next drawn; and the pass it was asked in.
    asks: Vec<words::Asked>,
    /// The words' last change was of their style: the name of its steps, if any.
    styled_step: Option<Option<&'static str>>,
    pub panels: Panels,
    /// The drag under way: its moves are one undo step.
    gesture: Option<String>,
    /// The drag of a Geometry tab's number or picture under way.
    scrub: Option<scrub::Scrub>,
    levels: levels::Picked,
    /// The canvas of a Fade's path: its tool, view and chosen points.
    path: fade_path::Canvas,
    /// How high the Triggers tab's rows were when last drawn.
    triggers_height: f32,
    wave: time_loops::WaveState,
    /// Peaks are asked for and have not come, for whatever cue was shown then.
    wave_reading: bool,
    counts: time_loops::Counts,
    /// An edit of one curve of a Fade is not made to the other.
    curves_apart: bool,
    /// The widgets drawn this frame that take keys of the list's while they have the focus.
    keys: Vec<Id>,
    /// Popped out and in front, its text is typed in, a control held or a menu open: the list it
    /// edits the choice of stays on that choice.
    pub busy: bool,
    /// The line at the foot: why the last thing typed or set was refused.
    pub refusal: Option<String>,
    /// Put the caret in the notes.
    pub focus_notes: bool,
    /// Put the caret in this field of the Basics tab, its text selected.
    pub focus_field: Option<crate::cues::Field>,
    /// The next key pressed becomes this cue's hotkey.
    pub recording: Option<CueId>,
    /// The pass the row that waits for it was last drawn in.
    recording_pass: u64,
    /// The second colour's lock was opened, and no colour picked yet.
    pub second_unlocked: bool,
    /// A move to the window or back, made once the frame is drawn.
    pop_asked: Option<bool>,
    /// The cues shown last.
    shown: u128,
    /// The inspector is in a window of its own.
    pub popped: bool,
    /// The Text tab's preview zoom in percent (0 is 100): a view only, never sent or saved.
    text_zoom: u32,
    /// The template whose tab is being drawn, for the fields typed in it.
    template: Option<Template>,
    /// The docked inspector's size when last drawn, and the window's when it is popped out.
    docked: egui::Vec2,
    popped_size: egui::Vec2,
    /// The tab shown for a cue list chosen in the sidebar.
    pub list_page: list::Page,
    /// What is typed in one of that list's fields.
    list_draft: Option<list::Draft>,
    /// The words of `list_draft` are not the list's.
    list_typed: bool,
    /// A save or close waits for what is typed in a list's field: it ends as it is next drawn.
    list_end_asked: bool,
    /// What the I/O tab's output-format line reads from: this machine's devices and where each
    /// patch plays, as last answered, and what the devices and warnings were when last asked.
    devices: io::Devices,
}

/// The place beside `now` in a strip of tabs.
fn step(now: usize, next: bool) -> Option<usize> {
    if next {
        now.checked_add(1)
    } else {
        now.checked_sub(1)
    }
}

impl State {
    pub fn of(owner: DocKey) -> Self {
        Self {
            owner: owner.0,
            ..Self::default()
        }
    }

    /// Whether the Triggers tab is the one shown.
    pub fn on_triggers(&self) -> bool {
        self.tab == Tab::Triggers
    }

    /// Whether a list shown is on its Triggers tab.
    pub fn on_list_triggers(&self) -> bool {
        self.list_page == list::Page::Triggers
    }

    /// Esc: what was typed is thrown away, but for a Text cue's words and the notes beside GO.
    pub fn cancel_typing(&mut self) {
        self.draft.take_if(|d| !d.kept);
        self.panels.drop_typed();
        self.list_draft = None;
    }

    /// Asks a list's field with something typed to end it as it is next drawn, as Return in it
    /// would. False when nothing is typed there.
    pub(super) fn ask_list_end(&mut self) -> bool {
        self.list_end_asked = self.list_draft.is_some();
        self.list_end_asked
    }

    /// Nothing is waited for any more: the field keeps the keys.
    pub(super) fn forget_list_end(&mut self) {
        self.list_end_asked = false;
    }

    /// The inspector has been drawn since [`Self::ask_list_end`].
    pub(super) fn list_ended(&mut self) {
        if std::mem::take(&mut self.list_end_asked) {
            self.list_draft = None;
        }
    }

    /// Whether text is being typed in one of its fields.
    #[cfg(test)]
    pub fn is_typing(&self) -> bool {
        self.draft.is_some() || self.list_draft.is_some()
    }

    /// The tab beside the one shown, which stays at an end, as AppKit's; of `list`'s while it is shown.
    pub fn step_tab(
        &mut self,
        doc: &Doc,
        selection: &Selection,
        list: Option<CueListId>,
        next: bool,
    ) {
        if let Some(list) = list.and_then(|l| doc.store.list(l)) {
            self.list_page = self.list_page.beside(list.is_cart(), next);
            return;
        }
        let all = selected(doc, selection);
        let Some(chosen) = Chosen::new(&all) else {
            return;
        };
        let tabs = tabs(&doc.store, chosen);
        let now = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        if let Some(tab) = step(now, next).and_then(|at| tabs.get(at)) {
            self.open(*tab);
        }
    }

    /// Moves the inspector to a window of its own, or back. The window opens as high as the
    /// docked inspector and its footer, three quarters as wide as the workspace window, from 800
    /// to 1200 points.
    pub fn set_popped(&mut self, popped: bool, ctx: &egui::Context) {
        if popped && !self.popped {
            let wide = ctx.content_rect().width();
            let least = Tool::Inspector.spec().least;
            let height = if self.docked.y > 1.0 {
                self.docked.y
            } else {
                super::window::INSPECTOR_HEIGHT
            };
            self.popped_size = egui::vec2(
                (wide * 0.75).max(least.x).min(1200.0),
                (height + POPPED_FOOTER).max(least.y),
            );
        }
        self.popped = popped;
    }

    /// The size the popped-out window opens at.
    pub fn popped_size(&self) -> egui::Vec2 {
        self.popped_size
    }

    pub fn open(&mut self, tab: Tab) {
        self.tab = tab;
        self.chosen.insert(self.kind, tab);
    }

    /// The tab a cue of type `kind` shows next, as when one was last chosen for it.
    pub fn open_for(&mut self, kind: &'static str, tab: Tab) {
        self.chosen.insert(kind, tab);
    }

    /// The cue `name` is being typed for: its field stays on it until typing ends.
    pub fn typing_for(&self, name: &str) -> Option<CueId> {
        let draft = self.draft.as_ref()?;
        let [cue] = draft.cues.as_slice() else {
            return None;
        };
        (draft.id == field_id(self.owner, cue.0.as_u128(), name)).then_some(*cue)
    }

    /// What is typed in a field of these cues now.
    fn typed_text(&self, chosen: Chosen<'_>, name: &str) -> Option<&str> {
        let draft = self.draft.as_ref()?;
        (draft.id == field_id(self.owner, chosen.key, name))
            .then_some(draft.text.words().text.as_str())
    }

    /// What is being typed in a Text cue's words, all of it sent already.
    pub(super) fn sent_words(&self) -> Option<Words> {
        let draft = self.draft.as_ref()?;
        draft.sent.clone().filter(|w| w == draft.text.words())
    }

    /// An undo or redo asked for while `asked` was typed has been made: the field shows what it
    /// left, unless more was typed since, which is an edit after it.
    pub(super) fn follow(&mut self, asked: &Words) {
        if let Some(draft) = &mut self.draft
            && draft.sent.as_ref() == Some(asked)
            && draft.text.words() == asked
        {
            draft.sent = None;
            draft.shown = asked.clone();
        }
    }

    /// Selects every point of the path whose canvas has the keys, if one does.
    pub fn select_points(&mut self) -> bool {
        self.path.select_all()
    }

    fn take_keys(&mut self, id: Id) {
        self.keys.push(id);
    }

    /// Whether a widget of the inspector has the keys the list would take, Delete and the arrows.
    pub fn has_keys(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused())
            .is_some_and(|focused| self.keys.contains(&focused))
    }

    /// A drag begins: its moves are one undo step.
    fn new_gesture(&mut self) {
        self.gesture = Some(uuid::Uuid::new_v4().to_string());
    }

    fn gesture_key(&self) -> Option<String> {
        self.gesture.clone()
    }

    /// The name of the drag a response is part of, a new one where it begins.
    pub fn gesture(&mut self, response: &egui::Response) -> String {
        if response.drag_started() || response.clicked() {
            self.gesture = None;
        }
        self.gesture
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
            .clone()
    }
}

fn selected<'a>(doc: &'a Doc, selection: &Selection) -> Vec<&'a Cue> {
    selection
        .in_order(&doc.store)
        .into_iter()
        .filter_map(|id| doc.store.cue(id))
        .collect()
}

/// The app's pass: the inspector popped out is drawn inside its workspace window's, and each window
/// counts passes of its own.
fn pass_of(ctx: &egui::Context) -> u64 {
    ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT)
}

/// Sends a draft whose field is gone from the window (another cue was chosen, the tab or the
/// inspector closed): nothing typed is lost by a click elsewhere.
pub fn settle(ctx: &egui::Context, view: &mut View<'_>) {
    if let Some(popped) = view.win.inspector.pop_asked.take() {
        view.win.inspector.set_popped(popped, ctx);
    }
    view.win.inspector.path.frame_ended();
    let pass = pass_of(ctx);
    // The row a key is waited for in is no longer shown: the key goes to the show again.
    let state = &mut view.win.inspector;
    if state.recording.is_some() && state.recording_pass != pass {
        state.recording = None;
    }
    if let Some(draft) = view.win.inspector.draft.take_if(|d| d.pass != pass) {
        send(view, draft);
    }
}

/// The notes being typed, of a window that goes with its workspace.
pub(super) fn take_notes(state: &mut State) -> Option<String> {
    let draft = state.draft.take_if(|d| d.notes)?;
    let words = draft.text.words();
    (words.text != draft.shown.text).then(|| words.text.clone())
}

/// The words typed and not sent, notes left out, as they have a place of their own. `list`: only those of a
/// list's own field, which nothing but its drawing can send; they are let go of.
pub(super) fn half_typed(window: &mut super::window::Window, list: bool) -> Vec<String> {
    let state = &mut window.inspector;
    if list {
        let draft = state.list_draft.take().filter(|_| state.list_typed);
        return draft.map(|d| d.text).into_iter().collect();
    }
    let draft = state.draft.as_ref().filter(|d| !d.notes);
    let words = draft.map(|d| (&d.text.words().text, &d.shown.text));
    let in_lists = window.list_windows.iter().filter_map(|w| w.editing());
    let cells = window.editing.iter().chain(in_lists);
    let typed = words
        .into_iter()
        .chain(cells.map(|c| (&c.text, &c.shown)))
        .filter(|(now, was)| now != was);
    typed.map(|(now, _)| now.clone()).collect()
}

/// Sends what is being typed now, before something that needs it: a save, a close.
pub fn commit_now(view: &mut View<'_>) {
    if let Some(draft) = view.win.inspector.draft.take() {
        send(view, draft);
    }
    let cells = view.win.list_windows.iter_mut();
    let cells: Vec<_> = cells.filter_map(|w| w.take_editing()).collect();
    for cell in view.win.editing.take().into_iter().chain(cells) {
        view.commit(&cell);
    }
}

/// What is typed goes to every cue it was typed for, or, refused for one, to none.
fn send(view: &mut View<'_>, draft: Draft) {
    let words = draft.text.words();
    if words == draft.sent.as_ref().unwrap_or(&draft.shown) {
        return;
    }
    let store = &view.doc.store;
    if draft.notes
        && !draft
            .cues
            .iter()
            .any(|id| lists::subject(store, *id).is_some())
    {
        view.out.push(Do::NotesLost(words.text.clone()));
        return;
    }
    let typed = Typed {
        words,
        apart: draft.apart,
    };
    if let Some(template) = &draft.template {
        match (draft.commit)(store, &template.cue, typed) {
            Ok(command) => {
                if let Some(edit) = command.and_then(|c| template.edit(c)) {
                    view.out.push(Do::Settings(edit));
                }
            }
            Err(why) => view.win.settings.say(why.to_owned()),
        }
        return;
    }
    let commands: Result<Vec<Option<Command>>, &'static str> = draft
        .cues
        .iter()
        .filter_map(|id| lists::subject(store, *id))
        .map(|cue| (draft.commit)(store, &view.win.sent.cue(view.out, &cue), typed))
        .collect();
    match commands {
        Ok(commands) => {
            if let Some(command) = cues::all(commands.into_iter().flatten().collect()) {
                view.out.push(match draft.cues.first() {
                    Some(cue) if draft.notes => {
                        let visit = view.win.inspector.visit(draft.id);
                        Do::Notes(command, *cue, words.text.clone(), visit)
                    }
                    _ => Do::Edit(command, None),
                });
            }
        }
        Err(why) => view.out.push(Do::Refuse(why.to_owned())),
    }
}

/// Sends what is typed in a field now, without ending the typing; `join` makes the edits one undo
/// step. `make` gives the edit whatever the cue holds: it may have the edit before still to come.
fn send_as_typed(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    join: Option<String>,
    make: impl Fn(&Cue, &Words) -> Option<Command>,
) {
    let id = field_id(view.win.inspector.owner, chosen.key, name);
    let Some(draft) = view.win.inspector.draft.as_mut().filter(|d| d.id == id) else {
        return;
    };
    let words = draft.text.words().clone();
    let commands = chosen.iter().filter_map(|cue| make(cue, &words));
    draft.sent = Some(words.clone());
    if let Some(command) = cues::all(commands.collect()) {
        view.out.push(Do::Edit(command, join));
    }
}

/// `owner`: the workspace window's key. A copy of a template or of a show has the same cue ids as
/// what it was copied from, and its fields are not the same fields.
fn field_id(owner: u64, key: u128, name: &str) -> Id {
    Id::unique(("typed", owner, key, name))
}

/// A text field over a value of the chosen cues: it shows what `text` reads, and what is typed is
/// sent when typing ends (Enter, Tab, a click elsewhere). `name` tells its fields apart and names
/// it to a screen reader. `edit` makes the field; [`entry`] gives one with AppKit's bezel.
pub fn typed(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    text: impl Fn(&Cue) -> String,
    commit: impl Fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str> + 'static,
    edit: impl for<'t> FnOnce(&'t mut String) -> TextEdit<'t>,
) -> egui::Response {
    typed_in(
        ui,
        view,
        chosen,
        name,
        text,
        commit,
        |ui, typing, id, mixed| {
            let mut field = edit(typing).id(id);
            if mixed {
                field = field.hint_text(strings::MIXED);
            }
            let response = ui.add(field);
            crate::ui::cue_list::select_on_tab(&response);
            response
        },
    )
}

/// How a typed field looks: AppKit's text field, `width` wide.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'h> {
    pub width: f32,
    pub size: Size,
    /// The text is centred, as in a level's box; else it starts at the left as AppKit's.
    pub centred: bool,
    /// The text ends at the right, as a time or a count.
    pub right: bool,
    /// What an empty field shows.
    pub hint: &'h str,
    /// The text drawn faint, as a value that is kept but off.
    pub faint: bool,
    /// One line, this high rather than the control size's.
    pub high: Option<f32>,
    /// Drawn faint whole, as an empty field that is off for several cues.
    pub blank: bool,
}

/// How much of a field that is off for several cues shows, as the macOS app's.
const BLANK: f32 = 0.45;

impl<'h> Entry<'h> {
    pub const fn new(width: f32) -> Self {
        Self {
            width,
            size: Size::Regular,
            centred: false,
            right: false,
            hint: "",
            faint: false,
            high: None,
            blank: false,
        }
    }
    /// A time or number field, 80 points wide as the macOS app's.
    pub const fn short() -> Self {
        Self::new(80.0)
    }
    pub const fn small(mut self) -> Self {
        self.size = Size::Small;
        self
    }
    pub const fn centred(mut self) -> Self {
        self.centred = true;
        self
    }
    pub const fn right(mut self) -> Self {
        self.right = true;
        self
    }
    pub const fn hint(mut self, hint: &'h str) -> Self {
        self.hint = hint;
        self
    }
    pub const fn faint(mut self, faint: bool) -> Self {
        self.faint = faint;
        self
    }
    pub const fn blank(mut self, blank: bool) -> Self {
        self.blank = blank;
        self
    }
    pub const fn high(mut self, height: f32) -> Self {
        self.high = Some(height);
        self
    }
    fn height(&self) -> f32 {
        self.high.unwrap_or_else(|| self.size.field_height())
    }
}

/// [`typed`] in AppKit's text field: its bezel, the text six points in, the focus ring while
/// typed in, faint while off.
pub fn entry(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    text: impl Fn(&Cue) -> String,
    commit: impl Fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str> + 'static,
    entry: Entry<'_>,
) -> egui::Response {
    let look = view.look;
    typed_in(
        ui,
        view,
        chosen,
        name,
        text,
        commit,
        |ui, typing, id, mixed| {
            let rect = ui
                .allocate_exact_size(
                    egui::vec2(entry.width, entry.height()),
                    egui::Sense::hover(),
                )
                .0;
            // Off, it keeps its bezel and shows its value in the faint ink, not faded twice.
            let colour = ctl::ink(&look, ui.is_enabled() && !entry.faint);
            let focused = ui.memory(|m| m.has_focus(id));
            if ui.is_rect_visible(rect) {
                let mut painter = ui.painter().clone();
                painter.set_opacity(if entry.blank { BLANK } else { 1.0 });
                ctl::field_bezel(&painter, rect, entry.size, focused, &look);
            }
            let hint = if mixed { strings::MIXED } else { entry.hint };
            let edit = TextEdit::singleline(typing)
                .id(id)
                .frame(Frame::NONE)
                .font(ctl::font(entry.size))
                .text_color(colour)
                .hint_text(
                    RichText::new(hint)
                        .font(ctl::font(entry.size))
                        .color(look.faint),
                )
                .margin(egui::Vec2::ZERO)
                .align(if entry.centred {
                    egui::Align2::CENTER_TOP
                } else if entry.right {
                    egui::Align2::RIGHT_TOP
                } else {
                    egui::Align2::LEFT_TOP
                });
            // The text's own line, centred in the bezel as AppKit centres it.
            let row = ui.fonts_mut(|f| f.row_height(&ctl::font(entry.size)));
            let inner = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 6.0, rect.center().y - row / 2.0),
                egui::vec2(rect.width() - 12.0, row),
            );
            // A text edit is at least the theme's control height; the bezel is the field.
            // A child of its own: the bezel already took the room in the row.
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            child.set_opacity(1.0);
            child.spacing_mut().interact_size.y = row;
            // Not being typed in, a value wider than the field ends in an ellipsis, as
            // AppKit's text field truncates its tail.
            let font = ctl::font(entry.size);
            let room = inner.width();
            let mut layouter = move |ui: &Ui,
                                     text: &dyn egui::TextBuffer,
                                     _: f32|
                  -> std::sync::Arc<egui::Galley> {
                let mut job = egui::text::LayoutJob::simple_singleline(
                    text.as_str().to_owned(),
                    font.clone(),
                    colour,
                );
                if !focused {
                    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
                }
                ui.painter().layout_job(job)
            };
            let edit = edit.desired_width(inner.width()).layouter(&mut layouter);
            // What it is to its caller is the whole field, its bezel too.
            let response = child.add_sized(inner.size(), edit).with_new_rect(rect);
            crate::ui::cue_list::select_on_tab(&response);
            // Its frame and scroll bar are the field's too.
            crate::ui::typing::own_area(ui.ctx(), id, rect);
            response
        },
    )
}

/// The chosen cues' notes in AppKit's text field, `size` large, which scrolls.
fn notes_entry(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    size: egui::Vec2,
) -> egui::Response {
    let look = view.look;
    let ink = ctl::ink(&look, ui.is_enabled());
    words::field(
        ui,
        view,
        chosen,
        strings::NOTES,
        Of::Notes,
        &Draw::notes(Size::Regular.font(), ink),
        |ui, edit, id, mixed| {
            let rect = ui.allocate_exact_size(size, egui::Sense::hover()).0;
            let focused = ui.memory(|m| m.has_focus(id));
            if ui.is_rect_visible(rect) {
                let mut painter = ui.painter().clone();
                painter.set_opacity(1.0);
                ctl::field_bezel(&painter, rect, Size::Regular, focused, &look);
            }
            let font = ctl::font(Size::Regular);
            let hint = if mixed { strings::MIXED } else { "" };
            let edit = edit
                .desired_rows(1)
                .frame(Frame::NONE)
                .font(font.clone())
                .hint_text(RichText::new(hint).font(font).color(look.faint))
                .margin(egui::Vec2::ZERO);
            let inner = rect.shrink2(egui::vec2(8.0, 5.0));
            // A child of its own: the bezel already took the room in the row.
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            child.set_opacity(1.0);
            let response = ScrollArea::vertical()
                .id_salt(("entry", id))
                .auto_shrink(false)
                .show(&mut child, |ui| {
                    let size = egui::vec2(inner.width() - 12.0, inner.height());
                    notes_keys(ui, id, edit, |ui, edit| {
                        ui.add_sized(size, edit.desired_width(size.x))
                    })
                })
                .inner;
            // Its frame and scroll bar are the field's too.
            crate::ui::typing::own_area(ui.ctx(), id, rect);
            response
        },
    )
}

/// A cue's notes, wherever they are shown: Return and Tab end the typing and leave the keys to the
/// list, and only Shift-Return types a new line, as in the macOS app.
fn notes_keys<'t>(
    ui: &mut Ui,
    id: Id,
    edit: TextEdit<'t>,
    add: impl FnOnce(&mut Ui, TextEdit<'t>) -> egui::Response,
) -> egui::Response {
    let ends = ui.memory(|m| m.has_focus(id))
        && ui.input_mut(|i| {
            let end = i.events.iter().position(|e| {
                matches!(e, egui::Event::Key { key: egui::Key::Tab, pressed: true, .. })
                    || matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. }
                        if !modifiers.shift)
            });
            // What was typed before it is in; nothing after it is.
            if let Some(end) = end {
                let mut at = 0;
                i.events.retain(|e| {
                    at += 1;
                    at <= end || !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))
                });
            }
            end.is_some()
        });
    let newline = egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter);
    let response = add(ui, edit.return_key(newline).lock_focus(true));
    if ends {
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    response
}

fn typed_in(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    text: impl Fn(&Cue) -> String,
    commit: impl Fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str> + 'static,
    add: impl FnOnce(&mut Ui, &mut String, Id, bool) -> egui::Response,
) -> egui::Response {
    let same = chosen.same(text);
    let mixed = same.is_none();
    let field = Field {
        name,
        now: Words::new(same.unwrap_or_default(), &[]),
        apart: false,
    };
    let commit: Commit = Box::new(move |store, cue, typed| commit(store, cue, &typed.words.text));
    typed_words(ui, view, chosen, field, commit, |ui, _, typing, id| {
        let mut text = typing.words().text.clone();
        let response = add(ui, &mut text, id, mixed);
        if text != typing.words().text {
            *typing = Words::new(text, &[]).into();
        }
        response
    })
}

/// What a field shows of the cues before anything is typed in it.
struct Field<'n> {
    name: &'n str,
    now: Words,
    /// The cues have the same words in other styles, and none is shown.
    apart: bool,
}

/// [`typed_in`] over words with styles: `add` draws the field over what is typed.
fn typed_words(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    field: Field<'_>,
    commit: Commit,
    add: impl FnOnce(&mut Ui, &mut View<'_>, &mut Edited, Id) -> egui::Response,
) -> egui::Response {
    let Field { name, now, apart } = field;
    let id = field_id(view.win.inspector.owner, chosen.key, name);
    let pass = pass_of(ui.ctx());
    let mine = view.win.inspector.draft.take_if(|d| d.id == id);
    let (shown, mut typing, apart, sent) = match mine {
        Some(draft) if draft.sent.is_some() || *draft.text.words() != draft.shown => {
            (draft.shown, draft.text, draft.apart, Some(draft.sent))
        }
        // Nothing typed is left: what was typed and undone can still be made again.
        Some(draft) if draft.shown == now => (now, draft.text, apart, Some(draft.sent)),
        Some(_) => (now.clone(), now.into(), apart, Some(None)),
        None => (now.clone(), now.into(), apart, None),
    };
    let response = add(ui, view, &mut typing, id);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, true, name);
        info.current_text_value = Some(typing.words().text.clone());
        info
    });
    if response.has_focus() || response.changed() || sent.is_some() {
        let old = view.win.inspector.draft.replace(Draft {
            id,
            cues: chosen.iter().map(|c| c.id).collect(),
            shown,
            text: typing,
            apart,
            sent: sent.flatten(),
            commit,
            pass,
            template: view.win.inspector.template.clone(),
            kept: name == strings::TEXT_FIELD || name == crate::ui::masthead::NOTES_FIELD,
            notes: name == strings::NOTES || name == crate::ui::masthead::NOTES_FIELD,
        });
        if let Some(old) = old {
            send(view, old);
        }
    }
    if response.lost_focus()
        && let Some(draft) = view.win.inspector.draft.take_if(|d| d.id == id)
    {
        view.win.inspector.leave_words(&draft);
        send(view, draft);
    }
    response
}

/// Makes the same change to the settings of each chosen cue, as one undo step; the moves of one
/// drag (`join`) are one too.
pub fn change(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    join: Option<String>,
    edit: impl Fn(&mut CueKind),
) {
    let commands = chosen
        .iter()
        .filter_map(|cue| cues::change(&view.win.sent.cue(view.out, cue), &edit));
    if let Some(command) = cues::all(commands.collect()) {
        view.out.push(Do::Edit(command, join));
    }
}

/// Sets a property of each chosen cue, as one undo step.
pub fn set(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    property: impl Fn(&Cue) -> openlab_core::CueProperty,
) {
    let commands = chosen
        .iter()
        .map(|cue| cues::set(cue.id, property(&view.win.sent.cue(view.out, cue))));
    if let Some(command) = cues::all(commands.collect()) {
        view.edit(command);
    }
}

/// A tick box over a setting of the chosen cues, small as the macOS app's: what it was set to,
/// when it is clicked. Cues that differ show the mixed mark and are all switched on.
pub fn tick(
    ui: &mut Ui,
    chosen: Chosen<'_>,
    name: &str,
    read: impl Fn(&Cue) -> bool,
) -> Option<bool> {
    tick_sized(ui, chosen, name, Size::Small, read)
}

/// [`tick`] at a control size of its own.
pub fn tick_sized(
    ui: &mut Ui,
    chosen: Chosen<'_>,
    name: &str,
    size: Size,
    read: impl Fn(&Cue) -> bool,
) -> Option<bool> {
    tick_told(ui, chosen, name, size, None, read)
}

/// The same with a tooltip, on or off.
pub fn tick_told(
    ui: &mut Ui,
    chosen: Chosen<'_>,
    name: &str,
    size: Size,
    tip: Option<&str>,
    read: impl Fn(&Cue) -> bool,
) -> Option<bool> {
    let now = chosen.same(read);
    let mark = match now {
        None => ctl::Tick::Mixed,
        Some(true) => ctl::Tick::On,
        Some(false) => ctl::Tick::Off,
    };
    let response = ctl::check(ui, mark, name, size);
    let clicked = response.clicked();
    if let Some(tip) = tip {
        response.on_hover_text(tip).on_disabled_hover_text(tip);
    }
    clicked.then_some(now != Some(true))
}

/// Whether an Audio, Mic or Video cue's levels send any channel to an output: a crosspoint
/// unmuted above silence.
fn routed(cue: &Cue) -> bool {
    matches!(
        cue.kind,
        CueKind::Audio { .. } | CueKind::Mic { .. } | CueKind::Video { .. }
    ) && cue.kind.levels().is_some_and(|l| {
        l.crosspoints
            .iter()
            .any(|c| !c.mute && c.db > openlab_core::SILENCE_DB)
    })
}

/// The width a pop-up needs for the widest of its items, as AppKit sizes one.
pub fn popup_width<'a>(ui: &Ui, items: impl IntoIterator<Item = &'a str>, size: Size) -> f32 {
    let room = match size {
        Size::Regular => 12.0 + 36.0,
        Size::Small => 10.0 + 30.0,
        Size::Mini => 8.0 + 24.0,
    };
    items
        .into_iter()
        .map(|t| ctl::text_width(ui, t, size).ceil())
        .fold(0.0, f32::max)
        + room
}

/// A small pop-up over a setting of the chosen cues: the item picked, when it is another.
/// `now`: `None` where the cues differ.
pub fn pick<T: PartialEq + Clone>(
    ui: &mut Ui,
    name: &str,
    width: f32,
    now: Option<&T>,
    items: &[(T, String)],
) -> Option<T> {
    pick_sized(ui, name, width, Size::Small, now, items)
}

/// [`pick`] at a control size of its own.
pub fn pick_sized<T: PartialEq + Clone>(
    ui: &mut Ui,
    name: &str,
    width: f32,
    size: Size,
    now: Option<&T>,
    items: &[(T, String)],
) -> Option<T> {
    pick_ruled(ui, name, width, size, now, items, &[])
}

/// [`pick_sized`] with a line over each item whose place is in `rules`.
pub fn pick_ruled<T: PartialEq + Clone>(
    ui: &mut Ui,
    name: &str,
    width: f32,
    size: Size,
    now: Option<&T>,
    items: &[(T, String)],
    rules: &[usize],
) -> Option<T> {
    let text = match now {
        None => strings::MIXED,
        Some(now) => items
            .iter()
            .find(|(item, _)| item == now)
            .map_or(strings::PATCH_GONE, |(_, text)| text.as_str()),
    };
    let mut picked = None;
    let (response, _) = ctl::popup(ui, text, Some(width), size, false, |ui| {
        for (at, (item, text)) in items.iter().enumerate() {
            if rules.contains(&at) {
                ctl::menu_separator(ui);
            }
            if ctl::menu_choice(ui, now == Some(item), text).clicked() && now != Some(item) {
                picked = Some(item.clone());
            }
        }
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, name);
        info.current_text_value = Some(text.to_owned());
        info
    });
    picked
}

/// The inspector's parts, as the macOS app lays them out: the tab strip 4 points in from the
/// top left, the pop-out button 8 in from the right, the tab under the strip 4 in from each
/// side, the room for a message line at the foot.
const EDGE: f32 = 4.0;
const POP_WIDTH: f32 = 22.0;
const POP_RIGHT: f32 = 8.0;
/// The message line under the tab, and the room round it.
const FOOT: f32 = 22.0;
/// A tab's own room inside the tab view.
const TAB_MARGIN: Margin = Margin {
    left: 12,
    right: 12,
    top: 8,
    bottom: 8,
};

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    view.win.inspector.keys.clear();
    crate::ui::curve::set_home(ui);
    let look = view.look;
    let doc = view.doc;
    let all = selected(doc, &view.win.selection);
    let chosen = Chosen::new(&all);
    let tabs = chosen.map_or_else(Vec::new, |c| tabs(&doc.store, c));
    if let Some(chosen) = chosen {
        let kind = chosen.same(|c| c.kind.type_name()).unwrap_or_default();
        let state = &mut view.win.inspector;
        if state.shown != chosen.key {
            state.shown = chosen.key;
            state.second_unlocked = false;
            state.refusal = None;
        }
        state.kind = kind;
        let last = state.chosen.get(kind).copied();
        state.tab = last.filter(|t| tabs.contains(t)).unwrap_or_default();
    }
    let whole = ui.available_rect_before_wrap();
    ui.painter().rect_filled(whole, 0.0, look.window);
    if !view.win.inspector.popped {
        view.win.inspector.docked = whole.size();
    }
    message(ui, view, whole);
    if let Some(shown) = view.win.inspected_list() {
        list::show(ui, view, whole, shown);
        ui.advance_cursor_after_rect(whole);
        return;
    }
    let Some(chosen) = chosen else {
        // Nothing chosen: no tabs, the one sentence in the middle.
        strip(ui, view, whole, &[], None);
        let galley = ui.painter().layout(
            strings::INSPECT_NONE.to_owned(),
            theme::semibold(24.0),
            look.faint,
            (whole.width() - 2.0 * TAB_MARGIN.left as f32).max(1.0),
        );
        let at = whole.center() - galley.size() / 2.0;
        let rect = egui::Rect::from_min_size(at.round(), galley.size());
        let response = ui.allocate_rect(rect, egui::Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, strings::INSPECT_NONE));
        ui.painter().galley(rect.min, galley, look.faint);
        return;
    };
    let shown = tabs.iter().position(|t| *t == view.win.inspector.tab);
    // Levels is marked while the cue sends a channel anywhere, as on the Mac.
    let routed = !chosen.many() && routed(chosen.first());
    // A Fade that follows its path leaves its curve and levels alone.
    let along_path = !chosen.many() && fade_path::follows(view, chosen.first());
    let parts: Vec<ctl::Tab<'_>> = tabs
        .iter()
        .map(|t| ctl::Tab {
            title: strings::tab(*t),
            marked: *t == Tab::Levels && routed,
            off: along_path && matches!(t, Tab::Curve | Tab::FadeLevels),
        })
        .collect();
    let (picked, room) = strip(ui, view, whole, &parts, shown);
    if let Some(tab) = picked.and_then(|i| tabs.get(i)) {
        view.win.inspector.open(*tab);
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
        ui.set_clip_rect(room.intersect(ui.clip_rect()));
        tab(ui, view, chosen, view.win.inspector.tab);
    });
    ui.advance_cursor_after_rect(whole);
}

/// The line at the inspector's foot: why the last edit was refused.
fn message(ui: &Ui, view: &View<'_>, whole: egui::Rect) {
    let Some(text) = &view.win.inspector.refusal else {
        return;
    };
    let line = egui::Rect::from_min_max(
        egui::pos2(whole.left() + 12.0, whole.bottom() - FOOT + 2.0),
        egui::pos2(whole.right() - 12.0, whole.bottom() - 4.0),
    );
    let red = view.look.red;
    let galley = ctl::truncated(ui, text, Size::Regular, line.width().max(1.0), red);
    ui.painter().galley(line.min, galley, red);
    ui.interact(line, Id::unique("inspector refusal"), egui::Sense::hover())
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
}

/// The tab strip 4 points in from the top left, the button that moves the inspector to a window
/// of its own and back at the right, and the room under them for the tab: the tab picked, and
/// that room.
fn strip(
    ui: &mut Ui,
    view: &mut View<'_>,
    whole: egui::Rect,
    parts: &[ctl::Tab<'_>],
    shown: Option<usize>,
) -> (Option<usize>, egui::Rect) {
    let strip = egui::Rect::from_min_max(
        whole.min + egui::vec2(EDGE, EDGE),
        egui::pos2(
            whole.right() - POP_RIGHT - POP_WIDTH - EDGE,
            whole.top() + EDGE + ctl::TAB_HEIGHT,
        ),
    );
    let picked = ui
        .scope_builder(egui::UiBuilder::new().max_rect(strip), |ui| {
            ScrollArea::horizontal()
                .id_salt("inspector tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ctl::tab_strip(ui, "inspector tab strip", parts, shown)
                    })
                    .inner
                })
                .inner
        })
        .inner;
    let pop = egui::Rect::from_min_size(
        egui::pos2(whole.right() - POP_RIGHT - POP_WIDTH, whole.top() + EDGE),
        egui::vec2(POP_WIDTH, ctl::TAB_HEIGHT),
    );
    let (drawing, name) = if view.win.inspector.popped {
        ("inspector-pop-in", strings::POP_IN)
    } else {
        ("inspector-pop-out", strings::POP_OUT)
    };
    let popper = ui
        .scope_builder(egui::UiBuilder::new().max_rect(pop), |ui| {
            ui.add_enabled_ui(!view.doc.show_mode(), |ui| {
                ctl::Button::icon(drawing, name)
                    .bezel(ctl::Bezel::Borderless)
                    .width(POP_WIDTH)
                    .height(ctl::TAB_HEIGHT)
                    .show(ui)
                    .on_hover_text(name)
            })
            .inner
        })
        .inner;
    if popper.clicked() {
        // Moved at the end of the frame: the inspector is drawn in one place a frame.
        view.win.inspector.pop_asked = Some(!view.win.inspector.popped);
        ui.ctx().request_repaint();
    }
    let room = egui::Rect::from_min_max(
        egui::pos2(whole.left() + EDGE, strip.bottom()),
        egui::pos2(
            whole.right() - EDGE,
            (whole.bottom() - FOOT).max(strip.bottom()),
        ),
    );
    (picked, room)
}

/// The chosen tab's contents, in the room under the strip.
fn tab(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, tab: Tab) {
    // What a tab shows may be read all the same in Show Mode and in another computer's show. Those of
    // effects lock their own parts, so that another effect can be opened or chosen to be read; so
    // do I/O, whose stage can still be watched, and Basics, whose target can still be shown.
    let reads = matches!(tab, Tab::Basics | Tab::AudioFx | Tab::VideoFx | Tab::Io);
    if !reads && view.doc.show_mode() {
        ui.disable();
    }
    if tab.fills() {
        // A Geometry tab's columns and preview run to the tab's edges.
        let edges = matches!(tab, Tab::Geometry | Tab::Network | Tab::FadeGeometry);
        let margin = if edges { Margin::ZERO } else { TAB_MARGIN };
        Frame::new().inner_margin(margin).show(ui, |ui| {
            if !reads && view.doc.edit_refusal().is_some() {
                ui.disable();
            }
            ui.set_min_size(ui.available_size());
            match tab {
                Tab::Levels => levels::show(ui, view, chosen, crate::levels::Side::Cue),
                Tab::Trim => levels::show(ui, view, chosen, crate::levels::Side::Trim),
                Tab::Curve => fade::show(ui, view, chosen),
                Tab::TimeLoops => time_loops::show(ui, view, chosen),
                Tab::Geometry => geometry::show(ui, view, chosen),
                Tab::Playlist => playlist::show(ui, view, chosen),
                Tab::Text => text::show(ui, view, chosen),
                Tab::Network => network::show(ui, view, chosen),
                Tab::FadeGeometry => fade_geometry::show(ui, view, chosen),
                Tab::AudioFx if matches!(chosen.first().kind, CueKind::Fade { .. }) => {
                    fade_rate::show(ui, view, chosen);
                }
                Tab::AudioFx => effects::show(ui, view, chosen),
                Tab::VideoFx => video_fx::show(ui, view, chosen),
                _ => {
                    let side = levels::fade_side(chosen.first());
                    levels::show(ui, view, chosen, side);
                }
            }
        });
        return;
    }
    let mut margin = TAB_MARGIN;
    let style = ui.style().clone();
    if tab == Tab::Triggers {
        // In a short inspector its last rows are below the foot: the bar says that there is more.
        ctl::legacy_scroller(ui, &view.look);
        // Rows higher than the tab take its margins, the lower first, then the empty line under
        // it, before they scroll, as the Mac's.
        let room = ui.max_rect();
        let spare = room.height() - view.win.inspector.triggers_height;
        #[allow(clippy::cast_possible_truncation)]
        let take = |spare: f32, most: i8| spare.clamp(0.0, f32::from(most)).floor() as i8;
        margin.top = take(spare, TAB_MARGIN.top);
        margin.bottom = take(spare - f32::from(margin.top), TAB_MARGIN.bottom);
        if spare < 0.0 {
            let foot = room.bottom() + (-spare).min(FOOT / 2.0);
            let room = room.with_max_y(foot);
            ui.set_clip_rect(room.expand2(egui::vec2(EDGE, 0.0)));
            ui.set_max_height(room.height());
        }
    }
    ScrollArea::vertical()
        .id_salt(("inspector", tab))
        .auto_shrink(false)
        .content_margin(margin)
        .show(ui, |ui| {
            ui.set_style(style);
            // The notes and the flag in Basics are for those who may only watch, too.
            if tab != Tab::Basics && view.doc.edit_refusal().is_some() {
                ui.disable();
            }
            match tab {
                Tab::Basics => basics::show(ui, view, chosen),
                Tab::Triggers => triggers::show(ui, view, chosen),
                Tab::Io => io::show(ui, view, chosen),
                Tab::Mode => controls::mode(ui, view, chosen),
                Tab::LoadTime => controls::load_time(ui, view, chosen),
                Tab::NewTarget => controls::new_target_tab(ui, view, chosen),
                Tab::Devamp => controls::devamp(ui, view, chosen),
                Tab::Midi => midi::show(ui, view, chosen),
                Tab::Timecode => timecode::show(ui, view, chosen),
                Tab::Levels
                | Tab::Trim
                | Tab::FadeLevels
                | Tab::Curve
                | Tab::TimeLoops
                | Tab::Geometry
                | Tab::Text
                | Tab::Network
                | Tab::FadeGeometry
                | Tab::Playlist
                | Tab::AudioFx
                | Tab::VideoFx => {}
            }
        });
}

/// The popped-out inspector's footer, which counts the selected cues.
const POPPED_FOOTER: f32 = 28.0;

/// The inspector in a window of its own while it is popped out, as the macOS app's: the one
/// inspector, titled with the workspace and the cue (or how many), with a footer counting the
/// selected cues. Closing the window puts it back in the workspace window; hiding the inspector
/// hides the window; Show Mode only locks it.
pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    view.win.inspector.busy = false;
    if !view.win.inspector.popped || !view.win.layout.inspector {
        return;
    }
    let all = selected(view.doc, &view.win.selection);
    let workspace = &view.doc.titled();
    let title = match all.as_slice() {
        [] => workspace.clone(),
        [one] => {
            let name = cues::title(&view.doc.store, one);
            strings::inspector_window_title(workspace, &name)
        }
        many => strings::inspector_window_cues(workspace, many.len()),
    };
    let count = strings::inspector_window_count(all.len());
    let which = Which::of(Tool::Inspector);
    let spec = Spec {
        size: view.win.inspector.popped_size,
        ..Tool::Inspector.spec()
    };
    let mut open = true;
    let mut frames = std::mem::take(&mut view.win.tools);
    let shown = tool_window::show_in(
        ctx,
        &mut frames,
        view.win.key.0,
        which,
        spec,
        &title,
        view.win.below_go,
        &mut open,
        |ui| {
            // As on the Mac, the inspector's window has the workspace's keys while in front:
            // GO, the key map, the menu commands and the hotkeys, not the list's own.
            if !ui.ctx().embed_viewports() {
                let focused = ui.input(|i| i.viewport().focused).unwrap_or(false);
                let front = tool_window::Front::Inspector {
                    typing: ui.ctx().text_edit_focused(),
                };
                tool_window::drop_typed_on_esc(ui.ctx(), view.win);
                view.win.tool_has_keys |= focused;
                if focused {
                    view.win.front = Some(front);
                }
                let doing = tool_window::Doing {
                    question: view.win.asking,
                    recording: view.win.inspector.recording.is_some(),
                    ..tool_window::Doing::default()
                };
                let presses = tool_window::keys_as(ui.ctx(), view.doc, front, doing);
                view.out.extend(presses.into_iter().map(Do::Press));
            }
            let look = view.look;
            // Edge to edge: the window's own margin is the inspector's.
            let whole = ui.clip_rect().intersect(ui.max_rect().expand(8.0));
            let body = egui::Rect::from_min_max(
                whole.min,
                egui::pos2(
                    whole.right(),
                    (whole.bottom() - POPPED_FOOTER).max(whole.top()),
                ),
            );
            let foot = egui::Rect::from_min_max(egui::pos2(whole.left(), body.bottom()), whole.max);
            ui.painter().rect_filled(whole, 0.0, look.window);
            // Drawn in children that do not count toward the window's size: the edge-to-edge
            // parts reach past its inside, and counting them would widen the window each frame.
            let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(body));
            show(&mut inside, view);
            let mut footer = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(foot.shrink2(egui::vec2(12.0, 0.0)))
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            ctl::label(
                &mut footer,
                &count,
                ctl::font(Size::Small),
                look.label_dim,
                None,
            );
            let mut free = footer.max_rect();
            free.min.x = footer.min_rect().right() + 12.0;
            super::remote_strip::foot(ui, view, free);
            ui.allocate_rect(ui.max_rect(), egui::Sense::hover());
            // Once drawn, so a field the keys have just gone to counts at once. Only while this
            // window is in front: a field left half typed must not hold the list as it runs.
            let front = ui.input(|i| i.viewport().focused).unwrap_or(false);
            view.win.inspector.busy = front
                && !ui.ctx().embed_viewports()
                && (ui.ctx().text_edit_focused()
                    || ui.input(|i| i.pointer.any_down())
                    || egui::Popup::is_any_open(ui.ctx()));
        },
    );
    view.win.tools = frames;
    // The whole panic: it also ends the typing and a hotkey's recording there.
    for _ in 0..shown.escapes {
        let panic = super::actions::Action::Panic;
        view.out.push(Do::Press(keys::Press::Act(panic)));
    }
    if !open {
        view.win.inspector.pop_asked = Some(false);
        ctx.request_repaint();
    }
}

/// A label in the left column of a form: the small system font in the secondary colour,
/// right-aligned in `width`, as high as a regular field so its words sit on the field's line.
pub fn label(ui: &mut Ui, width: f32, text: &str) {
    label_sized(ui, width, text, Size::Regular.field_height());
}

/// [`label`] beside a control `height` high.
pub fn label_sized(ui: &mut Ui, width: f32, text: &str, height: f32) {
    label_at(ui, width, text, height, true);
}

/// A row's label in the small secondary font, at the right of its `width` or at its left.
pub fn label_at(ui: &mut Ui, width: f32, text: &str, height: f32, right: bool) {
    let look = Look::from(ui);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    let galley = ctl::truncated(ui, text, Size::Small, width, look.label_dim);
    let x = if right {
        rect.right() - galley.size().x
    } else {
        rect.left()
    };
    let at = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at.round(), galley, look.label_dim);
}

/// A caption over a control, as the macOS app's: small, secondary, its own line.
pub fn caption(ui: &mut Ui, text: &str) {
    let look = Look::from(ui);
    ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
}

/// A one-line field for a time or a number.
pub fn short(text: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(text)
        .desired_width(80.0)
        .margin(egui::vec2(6.0, 4.0))
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use crate::ui::keys::Press;
    use crate::ui::tool_window::tests::{
        click_elsewhere, doc_of, drawn, drawn_apart, drawn_on, edits, key, panics, typed_in_each,
    };
    use crate::ui::window::Window;
    use egui::{Event, Key, Modifiers};

    /// The inspector popped out on the workspace's one cue, `tab` shown.
    fn popped(doc: &Doc, kind: &'static str, tab: Tab) -> impl Fn(&mut Window) + use<> {
        let cue = doc.store.workspace().cue_lists[0].cues[0].id;
        move |w| {
            w.inspector.popped = true;
            w.layout.inspector = true;
            w.selection.set(cue);
            w.inspector.open_for(kind, tab);
        }
    }

    fn shown(ui: &mut Ui, view: &mut View<'_>) {
        window(ui.ctx(), view);
        settle(ui.ctx(), view);
    }

    /// The inspector popped out after its workspace window has drawn a few passes, so the two count
    /// theirs apart; `at` is done to the window before the second pass it is out for.
    fn popped_later(
        kind: &'static str,
        tab: Tab,
        events: Vec<Vec<Event>>,
        at: impl Fn(&mut Window, CueId),
    ) -> (Vec<Do>, Window) {
        let doc = doc_of(kind);
        let cue = doc.store.workspace().cue_lists[0].cues[0].id;
        let mut frames = vec![Vec::new(); 5];
        frames.extend(events);
        let mut pass = 0;
        drawn_apart(&doc, frames, popped(&doc, kind, tab), |ui, view| {
            view.win.inspector.popped = pass >= 3;
            if pass == 4 {
                at(view.win, cue);
            }
            pass += 1;
            shown(ui, view);
        })
    }

    /// A key waited for in the inspector's own window is the hotkey, and does nothing in the show.
    #[test]
    fn a_hotkey_waited_for_in_the_inspectors_window_takes_the_next_key() {
        let space = key(Key::Space, Modifiers::NONE);
        let (out, _) = popped_later("memo", Tab::Triggers, vec![vec![space]], |w, cue| {
            w.inspector.recording = Some(cue);
        });
        let presses: Vec<_> = out.iter().filter(|d| matches!(d, Do::Press(_))).collect();
        assert!(
            matches!(presses.as_slice(), [Do::Press(Press::Record(Some(_)))]),
            "one press, the hotkey's"
        );
    }

    /// What is typed in the inspector's own window is sent when the typing ends, not as it goes.
    #[test]
    fn typing_in_the_inspectors_window_is_not_sent_a_letter_at_a_time() {
        let mut fields = 0;
        for tabs in 1..16 {
            let mut frames = vec![vec![key(Key::Tab, Modifiers::NONE)]; tabs];
            frames.extend(["7", "5"].map(|t| vec![Event::Text(t.into())]));
            let (out, win) = popped_later("memo", Tab::Basics, frames, |_, _| {});
            assert_eq!(edits(&out), 0, "{tabs} tabs in");
            fields += usize::from(win.inspector.is_typing());
        }
        assert!(fields >= 3, "{fields} fields typed in");
    }

    /// Esc in a field of the inspector's own window panics and drops what was typed, on every
    /// tab; Return, Tab and a click elsewhere keep it.
    #[test]
    fn esc_in_a_field_of_the_inspectors_window_panics_and_sends_nothing_typed() {
        let mut kept = Vec::new();
        for (kind, tab) in [
            ("memo", Tab::Basics),
            ("memo", Tab::Triggers),
            ("audio", Tab::TimeLoops),
            ("text", Tab::Geometry),
            ("fade", Tab::Curve),
            ("fade", Tab::FadeGeometry),
            ("timecode", Tab::Timecode),
        ] {
            let doc = doc_of(kind);
            let set = popped(&doc, kind, tab);
            let esc = [key(Key::Escape, Modifiers::NONE)];
            for (at, out) in typed_in_each(&doc, &esc, &set, shown).iter().enumerate() {
                assert_eq!((edits(out), panics(out)), (0, 1), "{kind} {tab:?} {at}");
            }
            let mut sent = 0;
            for end in [
                vec![key(Key::Enter, Modifiers::NONE)],
                vec![key(Key::Tab, Modifiers::NONE)],
                click_elsewhere(),
            ] {
                let fields = typed_in_each(&doc, &end, &set, shown);
                sent += fields.iter().filter(|out| edits(out) > 0).count();
            }
            kept.push((kind, tab, sent));
        }
        assert!(kept.iter().all(|(.., sent)| *sent >= 3), "{kept:?}");
    }

    /// The same of a cue list's own fields.
    #[test]
    fn esc_in_a_field_of_a_list_in_the_inspectors_window_sends_nothing_typed() {
        let doc = doc_of("memo");
        let set = |w: &mut Window| {
            w.inspector.popped = true;
            w.layout.inspector = true;
            let list = w.list;
            w.inspect_list(list);
        };
        let esc = [key(Key::Escape, Modifiers::NONE)];
        for out in typed_in_each(&doc, &esc, set, shown) {
            assert_eq!((edits(&out), panics(&out)), (0, 1));
        }
        let enter = [key(Key::Enter, Modifiers::NONE)];
        let fields = typed_in_each(&doc, &enter, set, shown);
        assert!(fields.iter().any(|out| edits(out) > 0));
    }

    /// The same of a level's box on the Levels and Trim boards.
    #[test]
    fn esc_in_a_level_of_the_inspectors_window_panics_and_sends_no_level() {
        let doc = doc_of("audio");
        for tab in [Tab::Levels, Tab::Trim] {
            let typed = |end: Key| {
                let frames = vec![
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    vec![Event::Text("1".to_owned())],
                    vec![key(end, Modifiers::NONE)],
                    Vec::new(),
                ];
                let mut at = 0;
                drawn_on(&doc, frames, popped(&doc, "audio", tab), |ui, view| {
                    at += 1;
                    if at == 2 {
                        view.win.inspector.levels.typing = Some(crate::levels::Slot::Main);
                        view.win.inspector.levels.fresh = true;
                    }
                    shown(ui, view);
                })
            };
            let (out, win) = typed(Key::Escape);
            assert_eq!((edits(&out), panics(&out)), (0, 1), "{tab:?}");
            assert_eq!(win.inspector.levels.typing, None);
            assert_eq!(edits(&typed(Key::Enter).0), 1, "{tab:?}");
        }
    }

    /// A Text cue's words typed so far are kept on Esc, as on the Mac, where each letter is an
    /// edit as it is typed; Esc is the panic all the same.
    #[test]
    fn esc_in_a_text_cues_words_panics_and_keeps_them() {
        let doc = doc_of("text");
        let set = popped(&doc, "text", Tab::Text);
        let words = field_id(
            doc.key.0,
            doc.store.workspace().cue_lists[0].cues[0].id.0.as_u128(),
            strings::TEXT_FIELD,
        );
        let frames = vec![
            Vec::new(),
            Vec::new(),
            vec![Event::Text("7".to_owned())],
            vec![key(Key::Escape, Modifiers::NONE)],
            Vec::new(),
        ];
        let mut at = 0;
        let (out, _) = drawn_on(&doc, frames, set, |ui, view| {
            at += 1;
            if at == 2 {
                ui.memory_mut(|m| m.request_focus(words));
            }
            shown(ui, view);
        });
        assert_eq!((edits(&out), panics(&out)), (1, 1));
    }

    /// The inspector popped out into a window of its own has the workspace's keys while in
    /// front, as on the Mac: GO and a cue's hotkey work there, and it says it has the keys so a
    /// held hotkey is let go of only when its key comes up.
    #[test]
    fn the_inspectors_window_in_front_takes_go_and_the_hotkeys() {
        let events = vec![
            key(Key::Space, Modifiers::NONE),
            key(Key::F5, Modifiers::NONE),
        ];
        let (out, win) = drawn(
            events,
            |w| {
                w.inspector.popped = true;
                w.layout.inspector = true;
            },
            |ui, view| window(ui.ctx(), view),
        );
        assert!(out.iter().any(|d| matches!(d, Do::Press(Press::GoKey(_)))));
        assert!(
            out.iter()
                .any(|d| matches!(d, Do::Press(Press::HotkeyDown(_, h)) if h.key == "f5"))
        );
        assert!(win.tool_has_keys);
    }

    /// Copy, Cut and Paste in the inspector's window are the cues', as on the Mac; in a field typed
    /// in they are its text's, and under a question no one's.
    #[test]
    fn copy_cut_and_paste_in_the_inspectors_window_are_the_cues_unless_text_is_typed() {
        use crate::ui::actions::Action;
        use crate::ui::keys::Press;
        let doc = doc_of("memo");
        let keys = || vec![Event::Copy, Event::Cut, Event::Paste("cues".to_owned())];
        let pressed = |typing: bool, asking: bool| {
            let set = |w: &mut Window| {
                popped(&doc, "memo", Tab::Basics)(w);
                w.asking = asking;
            };
            let cue = doc.store.workspace().cue_lists[0].cues[0].id;
            let name = field_id(
                doc.key.0,
                cue.0.as_u128(),
                strings::field(crate::cues::Field::Name),
            );
            let mut at = 0;
            let (out, _) = drawn_on(
                &doc,
                vec![Vec::new(), Vec::new(), keys()],
                set,
                |ui, view| {
                    at += 1;
                    if at == 2 && typing {
                        ui.memory_mut(|m| m.request_focus(name));
                    }
                    shown(ui, view);
                },
            );
            out.into_iter()
                .filter_map(|d| match d {
                    Do::Press(press) => Some(press),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pressed(false, false),
            [
                Press::Act(Action::Copy),
                Press::Act(Action::Cut),
                Press::Paste("cues".to_owned())
            ]
        );
        // The field has the text; the press only says that the clipboard has answered.
        assert_eq!(pressed(true, false), [Press::FieldPasted]);
        assert_eq!(pressed(false, true), []);
    }

    /// Typing in the inspector's window holds the choice of cues it edits while the playhead moves
    /// on (an OSC GO), as on the Mac; once it ends the choice follows. A field taken away would
    /// make the next Space GO.
    #[test]
    fn typing_in_the_inspectors_window_holds_the_selection_while_the_playhead_moves() {
        use openlab_core::protocol::{RuntimeChange, ServerMessage, Upsert};
        let mut doc = doc_of("memo");
        let list = doc.store.workspace().cue_lists[0].id;
        let first = doc.store.workspace().cue_lists[0].cues[0].id;
        let (command, second) =
            crate::cues::add(&doc.store, list, &[], "wait", None, None).unwrap();
        let Command::AddCue { cue, .. } = command else {
            panic!("an add");
        };
        doc.store.apply(ServerMessage::ModelChanged {
            revision: 2,
            upserts: vec![Upsert::Cue {
                list,
                parent: None,
                index: 1,
                cue: Box::new(cue),
            }],
            deletes: Vec::new(),
        });
        let playhead = |doc: &mut Doc, seq, cue| {
            let changes = vec![RuntimeChange::Playhead {
                list,
                cue: Some(cue),
                rev: seq,
                active: true,
                by: None,
            }];
            doc.store.apply(ServerMessage::Runtime { seq, changes });
        };
        playhead(&mut doc, 1, first);
        let name = field_id(
            doc.key.0,
            first.0.as_u128(),
            strings::field(crate::cues::Field::Name),
        );
        for typing in [true, false] {
            let set = |w: &mut Window| {
                w.sync(&doc, false, 0.0);
                w.inspector.popped = true;
                w.layout.inspector = true;
            };
            let mut at = 0;
            let (_, mut win) = drawn_on(&doc, vec![Vec::new(); 4], set, |ui, view| {
                at += 1;
                if at == 2 && typing {
                    ui.memory_mut(|m| m.request_focus(name));
                }
                shown(ui, view);
            });
            assert_eq!(win.selection.one(), Some(first));
            let mut moved = Doc::unattached(crate::ui::window::head_tests::store(
                doc.store.workspace().clone(),
            ));
            playhead(&mut moved, 1, second);
            win.sync(&moved, false, 0.0);
            let held = if typing { first } else { second };
            assert_eq!(win.selection.one(), Some(held), "typing: {typing}");
            win.inspector.busy = false;
            win.sync(&moved, false, 0.0);
            assert_eq!(win.selection.one(), Some(second));
        }
    }
}
