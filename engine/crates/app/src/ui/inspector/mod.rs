// SPDX-License-Identifier: GPL-3.0-or-later

//! The inspector: one file per tab. A tab draws from the cues it is given and pushes edits; it
//! keeps nothing but what is being typed, which is here for all of them ([`typed`]). With several
//! cues selected a tab shows what they share, and an edit is made to each of them as one undo
//! step.

pub mod basics;
mod controls;
mod fade;
mod fade_geometry;
mod geometry;
mod io;
mod levels;
mod midi;
mod network;
mod text;
mod time_loops;
mod timecode;
pub mod triggers;

use std::borrow::Cow;
use std::collections::HashMap;

use eframe::egui::{
    self, Align, Align2, Color32, ComboBox, Frame, Id, Layout, Margin, RichText, Role, ScrollArea,
    TextEdit, Ui, WidgetInfo,
};
use openlab_core::{Command, Cue, CueId, CueKind, CueProperty};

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
    Geometry,
    Text,
    FadeGeometry,
    Mode,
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
                | Self::FadeGeometry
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

/// The tabs the chosen cues have, in order.
pub fn tabs(store: &Store, chosen: Chosen<'_>) -> Vec<Tab> {
    let mut tabs = vec![Tab::Basics, Tab::Triggers];
    match chosen.first().kind {
        _ if chosen.same(|c| c.kind.type_name()).is_none() => {}
        CueKind::Audio { .. } if chosen.many() => {
            tabs.extend([Tab::Io, Tab::TimeLoops, Tab::Levels]);
        }
        CueKind::Audio { .. } => tabs.extend([Tab::Io, Tab::TimeLoops, Tab::Levels, Tab::Trim]),
        CueKind::Fade { .. } => {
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
            if !chosen.many() {
                tabs.push(Tab::Curve);
            }
            if sides.is_some() && chosen.iter().all(sounds) {
                tabs.push(Tab::FadeLevels);
            }
            if chosen.iter().all(|c| fade_geometry::shown(store, c)) {
                tabs.push(Tab::FadeGeometry);
            }
        }
        CueKind::Video { .. } => {
            tabs.extend([Tab::Io, Tab::Geometry, Tab::TimeLoops]);
            // A movie with sound has its levels too.
            if chosen.iter().all(|c| levels::sounds(store, c)) {
                tabs.push(Tab::Levels);
                if !chosen.many() {
                    tabs.push(Tab::Trim);
                }
            }
        }
        CueKind::Text { .. } => tabs.extend([Tab::Io, Tab::Geometry, Tab::Text]),
        CueKind::Group { .. } => tabs.push(Tab::Mode),
        CueKind::Load { .. } => tabs.push(Tab::LoadTime),
        CueKind::Target { .. } => tabs.push(Tab::NewTarget),
        CueKind::Devamp { .. } => tabs.push(Tab::Devamp),
        CueKind::Network { .. } => tabs.push(Tab::Network),
        CueKind::Midi { .. } => tabs.push(Tab::Midi),
        // Several keep their own times and channels.
        CueKind::Timecode { .. } if !chosen.many() => tabs.push(Tab::Timecode),
        _ => {}
    }
    tabs
}

/// What is being typed, until it is sent.
struct Draft {
    id: Id,
    cues: Vec<CueId>,
    /// What the field held when typing began: text left as it was is not sent.
    shown: String,
    text: String,
    commit: Commit,
    /// The pass it was last drawn in.
    pass: u64,
}

/// The edit typed text makes to one cue, as [`cues::Field::command`].
type Commit = Box<dyn Fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str>>;

#[derive(Default)]
pub struct State {
    /// The tab shown: the one last chosen for this type of cue, if the cue has it.
    tab: Tab,
    chosen: HashMap<&'static str, Tab>,
    kind: &'static str,
    draft: Option<Draft>,
    /// The drag under way: its moves are one undo step.
    gesture: Option<String>,
    levels: levels::Picked,
    wave: time_loops::WaveState,
    /// An edit of one curve of a Fade is not made to the other.
    curves_apart: bool,
    /// The widgets drawn this frame that take keys of the list's while they have the focus.
    keys: Vec<Id>,
    /// Put the caret in the notes.
    pub focus_notes: bool,
    /// The next key pressed becomes this cue's hotkey.
    pub recording: Option<CueId>,
}

impl State {
    /// Whether the Triggers tab is the one shown.
    pub fn on_triggers(&self) -> bool {
        self.tab == Tab::Triggers
    }

    /// Esc: what was typed is thrown away.
    pub fn cancel_typing(&mut self) {
        self.draft = None;
    }

    /// The tab beside the one shown, round the ends.
    pub fn step_tab(&mut self, doc: &Doc, selection: &Selection, next: bool) {
        let all = selected(doc, selection);
        let Some(chosen) = Chosen::new(&all) else {
            return;
        };
        let tabs = tabs(&doc.store, chosen);
        let now = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        let step = if next { 1 } else { tabs.len() - 1 };
        if let Some(tab) = tabs.get((now + step) % tabs.len().max(1)) {
            self.open(*tab);
        }
    }

    pub fn open(&mut self, tab: Tab) {
        self.tab = tab;
        self.chosen.insert(self.kind, tab);
    }

    /// The cue `name` is being typed for: its field stays on it until typing ends.
    pub fn typing_for(&self, name: &str) -> Option<CueId> {
        let draft = self.draft.as_ref()?;
        let [cue] = draft.cues.as_slice() else {
            return None;
        };
        (draft.id == field_id(cue.0.as_u128(), name)).then_some(*cue)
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

/// What is typed goes to every cue it was typed for, or, refused for one, to none.
fn send(view: &mut View<'_>, draft: Draft) {
    if draft.text == draft.shown {
        return;
    }
    let store = &view.doc.store;
    let commands: Result<Vec<Option<Command>>, &'static str> = draft
        .cues
        .iter()
        .filter_map(|id| store.cue(*id))
        .map(|cue| (draft.commit)(store, &as_sent(view.out, cue), &draft.text))
        .collect();
    match commands {
        Ok(commands) => {
            if let Some(command) = cues::all(commands.into_iter().flatten().collect()) {
                view.edit(command);
            }
        }
        Err(why) => view.out.push(Do::Say(why.to_owned())),
    }
}

fn field_id(key: u128, name: &str) -> Id {
    Id::unique(("typed", key, name))
}

/// A text field over a value of the chosen cues: it shows what `text` reads, and what is typed is
/// sent when typing ends (Enter, Tab, a click elsewhere). `name` tells its fields apart and names
/// it to a screen reader.
pub fn typed(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    name: &str,
    text: impl Fn(&Cue) -> String,
    commit: impl Fn(&Store, &Cue, &str) -> Result<Option<Command>, &'static str> + 'static,
    edit: impl for<'t> FnOnce(&'t mut String) -> TextEdit<'t>,
) -> egui::Response {
    let id = field_id(chosen.key, name);
    let pass = ui.ctx().cumulative_pass_nr();
    let mine = view.win.inspector.draft.take_if(|d| d.id == id);
    let same = chosen.same(text);
    let mixed = same.is_none();
    let now = same.unwrap_or_default();
    let (shown, mut typing) = match &mine {
        Some(draft) if draft.text != draft.shown => (draft.shown.clone(), draft.text.clone()),
        _ => (now.clone(), now),
    };
    let mut field = edit(&mut typing).id(id);
    if mixed {
        field = field.hint_text(strings::MIXED);
    }
    let response = ui.add(field);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, true, name);
        info.current_text_value = Some(typing.clone());
        info
    });
    if response.has_focus() || response.changed() || mine.is_some() {
        let old = view.win.inspector.draft.replace(Draft {
            id,
            cues: chosen.iter().map(|c| c.id).collect(),
            shown,
            text: typing,
            commit: Box::new(commit),
            pass,
        });
        if let Some(old) = old {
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

/// Makes the same change to the settings of each chosen cue, as one undo step; the moves of one
/// drag (`join`) are one too.
pub fn change(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    join: Option<String>,
    edit: impl Fn(&mut CueKind),
) {
    let commands = chosen.iter().filter_map(|cue| cues::change(cue, &edit));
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
        .map(|cue| cues::set(cue.id, property(&as_sent(view.out, cue))));
    if let Some(command) = cues::all(commands.collect()) {
        view.edit(command);
    }
}

/// The cue as the edits already made this frame leave it, for the settings one value holds
/// (triggers, fade and stop others, duck others). A click that ends typing makes two edits in one
/// frame, both built before the engine answers either: the later one has to start from the
/// earlier, or sending the whole value again would undo it.
pub(super) fn as_sent<'c>(out: &[Do], cue: &'c Cue) -> Cow<'c, Cue> {
    let mut sent = Cow::Borrowed(cue);
    for one in out {
        if let Do::Edit(command, _) = one {
            apply_sent(command, &mut sent);
        }
    }
    sent
}

fn apply_sent(command: &Command, cue: &mut Cow<'_, Cue>) {
    match command {
        Command::SetCueProperty { id, property } if *id == cue.id => match property {
            CueProperty::Triggers { value } => cue.to_mut().triggers = value.clone(),
            CueProperty::FadeAndStopOthers { value } => cue.to_mut().fade_and_stop_others = *value,
            CueProperty::DuckOthers { value } => cue.to_mut().duck_others = *value,
            _ => {}
        },
        Command::Transaction { commands } => {
            for command in commands {
                apply_sent(command, cue);
            }
        }
        _ => {}
    }
}

/// A tick box over a setting of the chosen cues: what it was set to, when it is clicked. Cues
/// that differ are all switched on.
pub fn tick(
    ui: &mut Ui,
    chosen: Chosen<'_>,
    name: &str,
    read: impl Fn(&Cue) -> bool,
) -> Option<bool> {
    let now = chosen.same(read);
    let mut on = now.unwrap_or(false);
    let tick = egui::Checkbox::new(&mut on, name).indeterminate(now.is_none());
    ui.add(tick).changed().then_some(on || now.is_none())
}

/// A pop-up over a setting of the chosen cues: the item picked, when it is another. `now`: `None`
/// where the cues differ.
pub fn pick<T: PartialEq + Clone>(
    ui: &mut Ui,
    name: &str,
    width: f32,
    now: Option<&T>,
    items: &[(T, String)],
) -> Option<T> {
    let text = match now {
        None => strings::MIXED,
        Some(now) => items
            .iter()
            .find(|(item, _)| item == now)
            .map_or(strings::PATCH_GONE, |(_, text)| text.as_str()),
    };
    let mut picked = None;
    let response = ComboBox::from_id_salt(name)
        .width(width)
        .height(360.0)
        .selected_text(text)
        .show_ui(ui, |ui| {
            for (item, text) in items {
                if ui.selectable_label(now == Some(item), text).clicked() && now != Some(item) {
                    picked = Some(item.clone());
                }
            }
        })
        .response;
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, true, name);
        info.current_text_value = Some(text.to_owned());
        info
    });
    picked
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    view.win.inspector.keys.clear();
    let look = view.look;
    let doc = view.doc;
    let all = selected(doc, &view.win.selection);
    let chosen = Chosen::new(&all);
    let tabs = chosen.map_or_else(Vec::new, |c| tabs(&doc.store, c));
    if let Some(chosen) = chosen {
        let kind = chosen.same(|c| c.kind.type_name()).unwrap_or_default();
        let state = &mut view.win.inspector;
        state.kind = kind;
        let last = state.chosen.get(kind).copied();
        state.tab = last.filter(|t| tabs.contains(t)).unwrap_or_default();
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
                        view.win.inspector.open(*tab);
                    }
                }
                if let Some(chosen) = chosen {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let title = if chosen.many() {
                            strings::cues_selected(all.len())
                        } else {
                            cues::title(&doc.store, chosen.first())
                        };
                        ui.add(
                            egui::Label::new(RichText::new(title).size(12.0).color(look.dim))
                                .truncate(),
                        );
                    });
                }
            });
        });
    let Some(chosen) = chosen else {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(strings::INSPECT_NONE).color(look.dim));
        });
        return;
    };
    let tab = view.win.inspector.tab;
    if tab.fills() {
        Frame::new()
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                match tab {
                    Tab::Levels => levels::show(ui, view, chosen, crate::levels::Side::Cue),
                    Tab::Trim => levels::show(ui, view, chosen, crate::levels::Side::Trim),
                    Tab::Curve => fade::show(ui, view, chosen),
                    Tab::TimeLoops => time_loops::show(ui, view, chosen),
                    Tab::Geometry => geometry::show(ui, view, chosen),
                    Tab::Text => text::show(ui, view, chosen),
                    Tab::FadeGeometry => fade_geometry::show(ui, view, chosen),
                    _ => {
                        let side = levels::fade_side(chosen.first());
                        levels::show(ui, view, chosen, side);
                    }
                }
            });
        return;
    }
    ScrollArea::vertical()
        .id_salt(("inspector", view.win.inspector.tab))
        .auto_shrink(false)
        .content_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| match view.win.inspector.tab {
            Tab::Basics => basics::show(ui, view, chosen),
            Tab::Triggers => triggers::show(ui, view, chosen),
            Tab::Io => io::show(ui, view, chosen),
            Tab::Mode => controls::mode(ui, view, chosen),
            Tab::LoadTime => controls::load_time(ui, view, chosen),
            Tab::NewTarget => controls::new_target_tab(ui, view, chosen),
            Tab::Devamp => controls::devamp(ui, view, chosen),
            Tab::Network => network::show(ui, view, chosen),
            Tab::Midi => midi::show(ui, view, chosen),
            Tab::Timecode => timecode::show(ui, view, chosen),
            Tab::Levels
            | Tab::Trim
            | Tab::FadeLevels
            | Tab::Curve
            | Tab::TimeLoops
            | Tab::Geometry
            | Tab::Text
            | Tab::FadeGeometry => {}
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
