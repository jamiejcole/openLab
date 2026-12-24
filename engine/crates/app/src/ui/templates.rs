// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace templates (WS-05), as the macOS app's TemplateCenter and TemplateWindows: the
//! chooser that opens a copy of one, the manager (default, rename, delete), the sheet that saves
//! the workspace as one, and the requests they make. Listing, reading and changing templates is
//! the engine's work; here a template's file is only shown in the file browser or copied out.
//!
//! None of it takes the show's keys. The chooser and the manager are windows of the app's that
//! open without the system's keys, and a key pressed in one does what it would do in the
//! workspace's window last in front, as in the Timecode Status window: Space is GO, Esc the
//! panic. The rename box takes what is typed only while its field has the caret, which with a
//! show in Show Mode it gets by a click; the save sheet is not there in Show Mode.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{
    self, Align, Color32, Context, FontId, Key, Pos2, Rect, Role, ScrollArea, Sense, Stroke, Ui,
    UiBuilder, ViewportCommand, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{ErrorCode, Request, ResultData, TemplateEntry, WireWarning};
use openlab_core::template_key;

use super::actions::Action;
use super::controls::{self, Button, Size};
use super::files::{self, Wanted};
use super::keys::Press;
use super::questions::{self, Kind, Question, Reply};
use super::stand_back::Asks;
use super::theme::Look;
use super::tool_window::{self, Doing, Frames, Front, Tool, Which};
use super::{App, Purpose};
use crate::client::{Answer, Doc, DocKey, Failure};
use crate::strings::{self, templates as words};

/// The owner the windows are drawn for: the app, not one of its workspaces.
pub const OWNER: u64 = u64::MAX - 2;

/// The templates of this computer as the engine last listed them, without the built-in blank one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<TemplateEntry>,
    /// The one New copies; none is blank. It may name a template that is gone.
    pub default: Option<String>,
    pub warning: Option<String>,
    /// Where their files are.
    pub folder: String,
    /// The engine has listed them: until then nothing is called the default.
    pub known: bool,
}

impl Listing {
    /// The default as the settings page names it, with what keeps it from being used.
    fn default_shown(&self) -> Option<String> {
        let name = self.known.then_some(self.default.as_ref())?;
        let Some(name) = name else {
            return Some(words::BLANK.to_owned());
        };
        Some(match self.entries.iter().find(|e| e.name == *name) {
            Some(entry) if entry.valid => name.clone(),
            Some(_) => format!("{name} {}", words::MARK_INVALID),
            None => format!("{name} {}", words::MARK_GONE),
        })
    }
}

/// Which template a row or tile stands for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    Blank,
    Named(String),
}

impl Choice {
    /// The wire's name of it: none is blank.
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Blank => None,
            Self::Named(name) => Some(name),
        }
    }
}

/// A template as the launcher, the File menu and the template windows list it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub choice: Choice,
    pub default: bool,
    pub valid: bool,
}

impl Item {
    pub fn title(&self) -> &str {
        self.choice.name().unwrap_or(words::BLANK)
    }

    /// What marks it: the default, or a file that cannot be used.
    pub fn marks(&self) -> Vec<&'static str> {
        let marks = [
            (self.default, words::MARK_DEFAULT),
            (!self.valid, words::MARK_INVALID),
        ];
        marks
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, m)| *m)
            .collect()
    }

    /// Its whole title with its marks.
    pub fn marked(&self) -> String {
        let mut out = self.title().to_owned();
        for mark in self.marks() {
            out.push(' ');
            out.push_str(mark);
        }
        out
    }
}

/// Blank first, then the engine's order.
pub fn items(listing: &Listing) -> Vec<Item> {
    let blank = Item {
        choice: Choice::Blank,
        default: listing.known && listing.default.is_none(),
        valid: true,
    };
    let saved = listing.entries.iter().map(|e| Item {
        choice: Choice::Named(e.name.clone()),
        default: listing.default.as_ref() == Some(&e.name),
        valid: e.valid,
    });
    std::iter::once(blank).chain(saved).collect()
}

/// The templates as a workspace window's File menu lists them.
#[derive(Clone, Debug, Default)]
pub struct Menu {
    pub items: Vec<Item>,
    /// An engine answers.
    pub ready: bool,
    /// The default, for the settings page; none until the engine has said.
    pub default: Option<String>,
}

/// Why something was not done. One for want of an engine goes when it is back.
#[derive(Clone, Debug, PartialEq)]
struct Said {
    text: String,
    until_connected: bool,
}

impl Said {
    fn of(failure: &Failure) -> Self {
        Self {
            text: words::failure(failure),
            until_connected: matches!(failure, Failure::NotConnected | Failure::Disconnected),
        }
    }
}

/// The chooser or the manager, while it is open.
#[derive(Default)]
struct Pane {
    selection: Option<Choice>,
    said: Option<Said>,
    /// It was asked for again: brought back if it was minimised.
    raise: bool,
}

/// The small box that renames a template.
struct Renamer {
    name: String,
    text: String,
    said: Option<Said>,
    /// It opens with the system's keys: not with a workspace in Show Mode.
    keys: bool,
    /// The caret goes into its field at the next pass.
    caret: bool,
    /// The field had the caret in the last pass.
    typing: bool,
}

/// The save sheet's part of its question; the name typed is the question's text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saver {
    items: Vec<Item>,
    warning: Option<String>,
    ready: bool,
    said: Option<Said>,
    /// The name the replace question is about, while it is up over the sheet.
    replacing: Option<String>,
    /// What Save or Replace was pressed for: the name, and whether it replaces that template.
    /// The name in the field can be another by the time it is done.
    storing: Option<(String, bool)>,
    /// How many refusals ([`App::refusals`]) stop no save: those before the sheet was asked for,
    /// and those it has told of.
    refusals: u64,
    /// Which sheet it is: an answer is only for the one that asked.
    id: u64,
}

/// What the app keeps of the templates.
#[derive(Default)]
pub struct State {
    pub listing: Listing,
    chooser: Option<Pane>,
    manager: Option<Pane>,
    renamer: Option<Renamer>,
    /// The template the delete question is about.
    deleting: Option<String>,
    /// A request that opens or changes something is on its way: a second click adds nothing.
    busy: bool,
    /// The workspace whose save as a template waits for the answers to its edits.
    storing: Option<DocKey>,
    /// How many save sheets there have been.
    sheets: u64,
    /// Only the newest listing is shown.
    asked: u64,
    connected: bool,
    /// The newest listing went with its engine: the next one is asked, and what was said goes.
    unlisted: bool,
    /// The workspaces in Show Mode in the last pass.
    showing: Vec<DocKey>,
    /// The launcher was drawn in the last pass, so its lists are followed.
    launcher: bool,
    /// The copies being written, and the window each was asked for in.
    exports: Vec<(Mode, mpsc::Receiver<Result<(), String>>)>,
    frames: Frames,
    /// Where the windows float on the screen, in pixels: what is under them takes no drop.
    pub(super) floats: Vec<Rect>,
}

/// The keys pressed in the template windows in this pass, for the window last in front.
#[derive(Default)]
pub(super) struct Taken {
    pub presses: Vec<Press>,
    /// One of them is in front: a hotkey held there is let go when its key comes up there.
    pub has_keys: bool,
}

/// What was asked for in a pane.
#[derive(Clone, Debug, PartialEq)]
enum Asked {
    /// Create, Save, or a double click in the chooser.
    Accept,
    Cancel,
    Default(Choice),
    Delete(String),
    Rename(String),
    Pick(Choice),
    /// From a tile's menu.
    Open(Choice),
    Reveal(String),
    Export(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    New,
    Manage,
    Save,
}

impl State {
    pub(super) fn asks_to_delete(&self) -> bool {
        self.deleting.is_some()
    }

    /// Whether a Return pressed in the launcher is for the template window standing over it.
    pub(super) fn takes_return(&self) -> bool {
        self.chooser.is_some() || self.manager.is_some()
    }

    fn shown(&self) -> bool {
        self.chooser.is_some() || self.manager.is_some() || self.launcher
    }
}

impl App {
    /// The templates as the menus and the launcher list them.
    pub fn template_items(&self) -> Vec<Item> {
        items(&self.templates.listing)
    }

    /// Asks the engine for the templates; the newest answer is shown.
    pub(super) fn list_templates(&mut self) {
        if !self.client.is_connected() {
            return;
        }
        self.templates.asked += 1;
        let mine = self.templates.asked;
        let call = self.client.app_request(Request::ListTemplates);
        self.then(call, move |app, answer| {
            if app.templates.asked != mine {
                return;
            }
            match answer.map(|body| body.data) {
                Ok(Some(ResultData::Templates(list))) => {
                    // Another default is what the launcher selects, whatever was picked before.
                    let old = &app.templates.listing;
                    if old.known && old.default != list.default {
                        app.launcher_chosen.template = None;
                    }
                    app.templates.listing = Listing {
                        entries: list.templates,
                        default: list.default,
                        warning: list.warning,
                        folder: list.folder,
                        known: true,
                    };
                    // What went is selected no more.
                    let all = items(&app.templates.listing);
                    let state = &mut app.templates;
                    for pane in [&mut state.chooser, &mut state.manager]
                        .into_iter()
                        .flatten()
                    {
                        (pane.selection).take_if(|c| all.iter().all(|i| i.choice != *c));
                    }
                }
                Ok(_) => {}
                Err(failure) => {
                    app.templates.unlisted =
                        matches!(failure, Failure::NotConnected | Failure::Disconnected);
                    app.templates.listing.warning = Some(strings::failure(&failure));
                }
            }
        });
    }

    /// Follows the engine's coming and going and Show Mode, before anything is drawn.
    pub(super) fn follow_templates(&mut self) {
        self.store_answered();
        self.take_exports();
        let connected = self.client.is_connected();
        let came = connected && !self.templates.connected;
        self.templates.connected = connected;
        // Whenever there is one, not as it comes: it can go and be back between two passes.
        if connected {
            let unlisted = std::mem::take(&mut self.templates.unlisted);
            if unlisted {
                self.templates.listing.warning = None;
            }
            let gone = |said: &mut Option<Said>| {
                said.take_if(|s| s.until_connected);
            };
            let state = &mut self.templates;
            for pane in [&mut state.chooser, &mut state.manager]
                .into_iter()
                .flatten()
            {
                gone(&mut pane.said);
            }
            if let Some(renamer) = &mut state.renamer {
                gone(&mut renamer.said);
            }
            let mut saving = false;
            for (_, question) in &mut self.questions {
                if let Kind::SaveTemplate(saver) = &mut question.kind {
                    gone(&mut saver.said);
                    saving = true;
                }
            }
            // The settings page names the default.
            let page = super::settings::Page::SavedTemplates;
            let named = |w: &super::window::Window| w.settings_open && w.settings_page == page;
            if (came || unlisted)
                && (saving || self.templates.shown() || self.windows.iter().any(named))
            {
                self.list_templates();
            }
        }
        let docs = self.client.docs().iter();
        let showing: Vec<DocKey> = docs
            .filter(|d| d.show_mode() && !d.is_remote())
            .map(|d| d.key)
            .collect();
        // What holds the keys is taken away as a show starts.
        if showing.iter().any(|k| !self.templates.showing.contains(k)) {
            self.templates.renamer = None;
        }
        self.templates.showing = showing;
        let (all, ready) = (self.template_items(), connected && !self.templates.busy);
        let warning = self.templates.listing.warning.clone();
        let default = self.templates.listing.default_shown();
        for (_, question) in &mut self.questions {
            if let Kind::SaveTemplate(saver) = &mut question.kind {
                saver.items.clone_from(&all);
                saver.warning.clone_from(&warning);
                saver.ready = ready;
            }
        }
        for window in &mut self.windows {
            window.templates.ready = connected;
            window.templates.items.clone_from(&all);
            window.templates.default.clone_from(&default);
        }
        self.tell_template_fallback();
    }

    /// New could not copy the default template and made a blank workspace: its footer says so,
    /// naming the template, once.
    fn tell_template_fallback(&mut self) {
        for window in &mut self.windows {
            if window.told_template_fallback {
                continue;
            }
            let Some(doc) = self.client.doc_mut(window.key) else {
                continue;
            };
            let found = doc.store.warnings.iter().find(
                |w| matches!(w, WireWarning::Notice { code, .. } if code == "template_unavailable"),
            );
            if let Some(why) = found.and_then(strings::problems::named_detail) {
                window.told_template_fallback = true;
                doc.notice(why);
            }
        }
    }

    /// The launcher is drawn (`on`) or not: its lists are read as it comes.
    pub(super) fn launcher_templates(&mut self, on: bool) {
        if on && !std::mem::replace(&mut self.templates.launcher, on) {
            self.list_templates();
        }
        self.templates.launcher = on;
    }

    // Windows

    pub(super) fn choose_template(&mut self) {
        let pane = self.templates.chooser.get_or_insert_default();
        (pane.raise, pane.said) = (true, None);
        self.list_templates();
    }

    pub(super) fn manage_templates(&mut self) {
        let pane = self.templates.manager.get_or_insert_default();
        (pane.raise, pane.said) = (true, None);
        self.list_templates();
    }

    /// The sheet that saves the workspace as a template. Not in Show Mode, where no sheet may
    /// hold the keys, nor over another.
    pub(super) fn save_as_template(&mut self, key: DocKey) {
        let show = self.doc(key).is_none_or(Doc::show_mode);
        let asked = self
            .questions
            .iter()
            .any(|(d, _)| d.is_none_or(|d| d == key));
        if show || asked || !self.client.is_connected() {
            return;
        }
        self.templates.sheets += 1;
        let saver = Saver {
            refusals: self.window_mut(key).map_or(0, |w| w.refusals_before),
            id: self.templates.sheets,
            ..Saver::default()
        };
        let question = Question::new(Kind::SaveTemplate(Box::new(saver)));
        self.questions.push_back((Some(key), question));
        self.list_templates();
    }

    // Files

    /// Shows a template's file in the file browser; its folder when the file is gone.
    fn reveal_template(&self, name: String) {
        let folder = PathBuf::from(&self.templates.listing.folder);
        // On a thread of its own: a stalled disk never holds the window.
        let spawned = (std::thread::Builder::new().name("template file".to_owned())).spawn(
            move || -> std::io::Result<()> {
                super::inspector::basics::show_file(&file_of(&folder, &name)).inspect_err(|why| {
                    crate::applog::log(&format!("template {name} was not shown: {why}"));
                })
            },
        );
        if let Err(why) = spawned {
            crate::applog::log(&format!("a template's file was not shown: {why}"));
        }
    }

    /// Asks where a copy of a template's file goes, and writes it there.
    fn export_template(&mut self, mode: Mode, name: String) {
        let wanted = Wanted::SaveAs {
            name: name.clone(),
            folder: None,
        };
        let then = Box::new(move |app: &mut App, to: PathBuf| app.copy_template(mode, &name, to));
        self.pick(wanted, Purpose::Then(then));
    }

    fn copy_template(&mut self, mode: Mode, name: &str, to: PathBuf) {
        // The path of another computer's show names no file of this one.
        let docs = self.client.docs().iter().filter(|d| !d.is_remote());
        let open: Vec<PathBuf> = docs
            .filter_map(|d| d.store.document.path.as_ref().map(PathBuf::from))
            .collect();
        let folder = PathBuf::from(&self.templates.listing.folder);
        let (name, wake) = (name.to_owned(), self.wake.clone());
        let (send, receive) = mpsc::channel();
        // A thread that could not be started drops the sender, which is said as a failure.
        let _ = (std::thread::Builder::new().name("template copy".to_owned())).spawn(move || {
            // Its window would go on over a file that is another show's.
            let copied = if open.iter().any(|path| files::same_file(path, &to)) {
                Err(words::EXPORT_OPEN.to_owned())
            } else {
                copy_out(&file_of(&folder, &name), &to)
                    .map_err(|why| words::export_failed(&why.to_string()))
            };
            let _ = send.send(copied);
            wake();
        });
        self.templates.exports.push((mode, receive));
    }

    /// Takes in what became of the copies being written.
    fn take_exports(&mut self) {
        let mut done = Vec::new();
        self.templates.exports.retain(|(mode, copy)| {
            let answer = match copy.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => Err(words::export_failed("not started")),
                Ok(answer) => answer,
            };
            done.push((*mode, answer));
            false
        });
        for (mode, answer) in done {
            if let Err(why) = answer {
                self.export_failed(mode, why);
            }
            // It may have been put among the templates.
            self.list_templates();
        }
    }

    /// Said in the window the copy was asked for in, or by a dialog when that has gone.
    fn export_failed(&mut self, mode: Mode, text: String) {
        let pane = match mode {
            Mode::New => &mut self.templates.chooser,
            _ => &mut self.templates.manager,
        };
        match pane {
            Some(pane) => {
                pane.said = Some(Said {
                    text,
                    until_connected: false,
                });
            }
            None => self.problem(None, words::EXPORT_TITLE, text),
        }
    }

    fn close_manager(&mut self) {
        self.templates.manager = None;
        self.templates.renamer = None;
        self.templates.deleting = None;
    }

    /// A Return pressed in the launcher with a template window over it: the chooser opens what is
    /// picked in it, the manager and its question do nothing.
    pub(super) fn template_return(&mut self) {
        if self.templates.deleting.is_none()
            && let Some(choice) = self.picked()
        {
            self.open_template(choice);
        }
    }

    /// What the chooser would open now.
    fn picked(&self) -> Option<Choice> {
        let choice = self.templates.chooser.as_ref()?.selection.clone()?;
        let usable = (self.template_items().iter()).any(|i| i.choice == choice && i.valid);
        (usable && self.client.is_connected() && !self.templates.busy).then_some(choice)
    }

    // Requests

    /// A new workspace copied from the template at this place of [`Self::template_items`].
    pub(super) fn open_listed(&mut self, at: usize) {
        if let Some(item) = self
            .template_items()
            .into_iter()
            .nth(at)
            .filter(|i| i.valid)
        {
            self.open_template(item.choice);
        }
    }

    /// A new workspace copied from `choice`. A failure is said in the chooser.
    fn open_template(&mut self, choice: Choice) {
        if std::mem::replace(&mut self.templates.busy, true) {
            return;
        }
        let name = choice.name().map(str::to_owned);
        let call = (self.client).document_request(Request::NewFromTemplate { name });
        self.opening += 1;
        self.then(call, |app, answer| {
            app.opening = app.opening.saturating_sub(1);
            app.templates.busy = false;
            match answer {
                Ok(_) => app.templates.chooser = None,
                Err(failure) => {
                    let pane = app.templates.chooser.get_or_insert_default();
                    (pane.raise, pane.said) = (true, Some(Said::of(&failure)));
                    app.list_templates();
                }
            }
        });
    }

    /// Asks for a change; a refusal is said in the manager. Then the templates are listed again.
    fn change_template(&mut self, request: Request) {
        if std::mem::replace(&mut self.templates.busy, true) {
            return;
        }
        if let Some(pane) = &mut self.templates.manager {
            pane.said = None;
        }
        let call = self.client.app_request(request);
        self.then(call, |app, answer| {
            app.templates.busy = false;
            if let (Err(failure), Some(pane)) = (&answer, &mut app.templates.manager) {
                pane.said = Some(Said::of(failure));
            }
            app.list_templates();
        });
    }

    /// A refused name keeps the box open with the reason under it.
    fn rename_template(&mut self) {
        let Some(renamer) = self
            .templates
            .renamer
            .as_ref()
            .filter(|_| !self.templates.busy)
        else {
            return;
        };
        let (name, new_name) = (renamer.name.clone(), renamer.text.clone());
        if name == new_name {
            self.templates.renamer = None;
            return;
        }
        self.templates.busy = true;
        let call = self.client.app_request(Request::RenameTemplate {
            name: name.clone(),
            new_name: new_name.clone(),
        });
        self.then(call, move |app, answer| {
            let state = &mut app.templates;
            state.busy = false;
            let mine = state.renamer.as_mut().filter(|r| r.name == name);
            match answer {
                Ok(_) => {
                    if mine.is_some() {
                        state.renamer = None;
                    }
                    if let Some(pane) = &mut state.manager {
                        pane.selection = Some(Choice::Named(new_name));
                    }
                }
                Err(failure) => {
                    if let Some(renamer) = mine {
                        renamer.said = Some(Said::of(&failure));
                        // Return took the caret out of the field: the name is there to correct.
                        renamer.caret = state.showing.is_empty();
                    }
                }
            }
            app.list_templates();
        });
    }

    fn saver(&mut self, key: DocKey) -> Option<&mut Saver> {
        let mut questions = self.questions.iter_mut().filter(|(d, _)| *d == Some(key));
        questions.find_map(|(_, q)| match &mut q.kind {
            Kind::SaveTemplate(saver) => Some(&mut **saver),
            _ => None,
        })
    }

    /// How many edits of the workspace were refused, by its window or by the engine.
    pub(super) fn refusals(&self, key: DocKey) -> u64 {
        let window = self.windows.iter().find(|w| w.key == key);
        window.map_or(0, |w| w.refusals) + self.doc(key).map_or(0, |d| d.edits_refused)
    }

    /// Saves the workspace under the name Save or Replace was pressed for; an existing template
    /// is replaced only after asking. What was typed in the workspace has gone out before.
    pub(super) fn store_template(&mut self, key: DocKey) {
        if self.saver(key).is_none() || std::mem::replace(&mut self.templates.busy, true) {
            return;
        }
        self.templates.storing = Some(key);
        self.store_answered();
    }

    /// Carries out the save asked for once the engine has answered the workspace's edits. With
    /// one refused, what the template would hold is not what was typed: none is saved, and the
    /// sheet says why. Said, it stops no other save: the refused field shows the show's value.
    fn store_answered(&mut self) {
        let Some(key) = self.templates.storing else {
            return;
        };
        if self.client.answering(key) {
            return;
        }
        self.templates.storing = None;
        self.templates.busy = false;
        let refusals = self.refusals(key);
        // Show Mode, Esc or a close may have taken the sheet away meanwhile.
        let Some(saver) = self.saver(key) else {
            return;
        };
        let Some((name, replace)) = saver.storing.take() else {
            return;
        };
        saver.said = None;
        if refusals > std::mem::replace(&mut saver.refusals, refusals) {
            saver.said = Some(Said {
                text: words::ERROR_EDIT.to_owned(),
                until_connected: false,
            });
            return;
        }
        let id = saver.id;
        self.templates.busy = true;
        let request = Request::SaveTemplate {
            name: name.clone(),
            replace,
        };
        let call = self.client.request(key, request);
        self.then(call, move |app, answer: Answer| {
            app.templates.busy = false;
            if let Some(saver) = app.saver(key).filter(|s| s.id == id) {
                match answer {
                    Ok(_) => app
                        .questions
                        .retain(|(_, q)| !matches!(&q.kind, Kind::SaveTemplate(s) if s.id == id)),
                    Err(failure)
                        if !replace && failure.code() == Some(ErrorCode::AlreadyExists) =>
                    {
                        saver.replacing = Some(name);
                    }
                    Err(failure) => saver.said = Some(Said::of(&failure)),
                }
            }
            app.list_templates();
        });
    }

    // Drawing

    /// Draws the chooser, the manager and the rename box over the window being drawn, in `room`
    /// where the system gives no windows of their own. `keys_for`: the workspace's window last in
    /// front, whose keys a press in them is.
    pub(super) fn template_windows(
        &mut self,
        ctx: &Context,
        room: Rect,
        keys_for: Option<(DocKey, Front, Doing)>,
    ) -> Taken {
        let mut taken = Taken::default();
        self.templates.floats.clear();
        let mut asked = Vec::new();
        let mut panics = 0;
        for mode in [Mode::New, Mode::Manage] {
            let (tool, title) = match mode {
                Mode::New => (Tool::TemplateChooser, words::NEW_TITLE),
                _ => (Tool::TemplateManager, words::MANAGE_TITLE),
            };
            let all = self.template_items();
            let ready = self.client.is_connected() && !self.templates.busy;
            let exports = self.templates.showing.is_empty() && self.dialog.is_none();
            let doc = keys_for.and_then(|(k, f, d)| self.client.doc(k).map(|doc| (doc, f, d)));
            let state = &mut self.templates;
            let deleting = state.deleting.clone().filter(|_| mode == Mode::Manage);
            let pane = match mode {
                Mode::New => &mut state.chooser,
                _ => &mut state.manager,
            };
            let Some(pane) = pane else { continue };
            let message =
                (pane.said.as_ref().map(|s| s.text.as_str())).or(state.listing.warning.as_deref());
            let raise = std::mem::take(&mut pane.raise);
            let mut answer = None;
            let mut open = true;
            let shown = tool_window::show_in(
                ctx,
                &mut state.frames,
                OWNER,
                Which::of(tool),
                tool.spec(),
                title,
                room,
                &mut open,
                |ui| {
                    take_keys(ui, doc, &mut taken);
                    note_place(ui, raise, &mut state.floats);
                    let whole = super::settings::inside(ui);
                    ui.painter().rect_filled(whole, 0.0, Look::from(ui).window);
                    let what = Contents {
                        mode,
                        items: &all,
                        selection: pane.selection.as_ref(),
                        message,
                        ready,
                        exports,
                    };
                    let inner = whole.shrink2(vec2(20.0, 16.0));
                    enabled(ui, inner, deleting.is_none(), |ui| {
                        if let Some(one) = contents(ui, inner, &what, None) {
                            asked.push((mode, one));
                        }
                    });
                    if let Some(name) = &deleting {
                        let kind = Kind::DeleteTemplate { name: name.clone() };
                        answer = questions::sheet(ui.ctx(), Asks::DeleteTemplate, whole, &kind);
                    }
                },
            );
            panics += shown.escapes;
            if !open {
                asked.push((mode, Asked::Cancel));
            }
            match answer {
                Some(Reply::Yes) => {
                    if let Some(name) = self.templates.deleting.take() {
                        self.change_template(Request::DeleteTemplate { name });
                    }
                }
                Some(_) => self.templates.deleting = None,
                None => {}
            }
        }
        for (mode, one) in asked {
            self.asked_in(mode, one);
        }
        let doc = keys_for.and_then(|(k, f, d)| self.client.doc(k).map(|doc| (doc, f, d)));
        let ready = self.client.is_connected() && !self.templates.busy;
        let (escapes, rename) = rename_box(ctx, &mut self.templates, room, ready, doc, &mut taken);
        if rename {
            self.rename_template();
        }
        for _ in 0..panics + escapes {
            self.panic(keys_for.map(|(key, ..)| key));
        }
        taken
    }

    fn asked_in(&mut self, mode: Mode, asked: Asked) {
        let pane = match mode {
            Mode::New => &mut self.templates.chooser,
            _ => &mut self.templates.manager,
        };
        match asked {
            Asked::Pick(choice) => {
                if let Some(pane) = pane {
                    pane.selection = Some(choice);
                }
            }
            Asked::Cancel if mode == Mode::New => self.templates.chooser = None,
            Asked::Cancel => self.close_manager(),
            Asked::Accept => {
                if let Some(choice) = self.picked() {
                    self.open_template(choice);
                }
            }
            Asked::Default(choice) => {
                let name = choice.name().map(str::to_owned);
                self.change_template(Request::SetDefaultTemplate { name });
            }
            Asked::Delete(name) => self.templates.deleting = Some(name),
            Asked::Rename(name) => {
                self.templates.renamer = Some(Renamer {
                    text: name.clone(),
                    name,
                    said: None,
                    keys: self.templates.showing.is_empty(),
                    caret: self.templates.showing.is_empty(),
                    typing: false,
                });
            }
            Asked::Open(choice) => self.open_template(choice),
            Asked::Reveal(name) => self.reveal_template(name),
            Asked::Export(name) => self.export_template(mode, name),
        }
    }
}

/// Where template `name` is: the file named so, else the one the engine lists by that name (its
/// name in another case or Unicode form).
fn file_of(folder: &Path, name: &str) -> PathBuf {
    let file = folder.join(format!("{name}.{}", files::EXTENSION));
    if file.symlink_metadata().is_ok() {
        return file;
    }
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all = entries.map(|e| e.path()).filter(|path| {
        let show = |e: &std::ffi::OsStr| e.eq_ignore_ascii_case(files::EXTENSION);
        let named = |s: &std::ffi::OsStr| template_key(&s.to_string_lossy()) == template_key(name);
        path.extension().is_some_and(show) && path.file_stem().is_some_and(named)
    });
    all.next().unwrap_or(file)
}

/// Copies a template's file to `to`, which the operator has agreed to replace. A copy onto the
/// template itself, or one that fails, leaves what is there whole.
fn copy_out(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.symlink_metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    files::write_whole(to, |part| std::fs::copy(from, part).map(drop))
}

/// The workspace's keys pressed in this window, when it is a window of its own and in front.
fn take_keys(ui: &Ui, keys_for: Option<(&Doc, Front, Doing)>, taken: &mut Taken) {
    if ui.ctx().embed_viewports() || !ui.input(|i| i.viewport().focused).unwrap_or(false) {
        return;
    }
    if let Some((doc, front, doing)) = keys_for {
        taken.has_keys |= front.place(doing).is_some();
        let presses = tool_window::keys_as(ui.ctx(), doc, front, doing);
        taken.presses.extend(presses);
    } else if !controls::menu_open(ui.ctx()) && ui.input(|i| i.key_pressed(Key::Enter)) {
        // Over the launcher, whose Return is the template window's.
        taken.presses.push(Press::Act(Action::TemplateReturn));
    }
}

/// Notes where a window of its own floats, and brings it back when it is asked for again. It is
/// never given the system's keys: they are the show's.
fn note_place(ui: &Ui, raise: bool, floats: &mut Vec<Rect>) {
    if ui.ctx().embed_viewports() {
        return;
    }
    floats.extend(super::carry::screen_rect(ui.ctx()));
    if raise && ui.input(|i| i.viewport().minimized) == Some(true) {
        (ui.ctx()).send_viewport_cmd(ViewportCommand::Minimized(false));
    }
}

/// The rename box: 390 wide, as high as what it holds. How often Esc was pressed in it, and
/// whether to rename.
fn rename_box(
    ctx: &Context,
    state: &mut State,
    room: Rect,
    ready: bool,
    keys_for: Option<(&Doc, Front, Doing)>,
    taken: &mut Taken,
) -> (usize, bool) {
    const WIDTH: f32 = 390.0;
    const INNER: f32 = 350.0;
    let Some(renamer) = &mut state.renamer else {
        return (0, false);
    };
    let field = Size::Regular.field_height();
    let button = Size::Regular.height();
    let said = renamer.said.as_ref().map(|s| s.text.clone());
    let high = said.as_ref().map(|text| {
        let look = Look::of(ctx.global_style().visuals.dark_mode);
        let job = message_job(text, look.red, INNER);
        ctx.fonts_mut(|f| f.layout_job(job)).size().y
    });
    let height = 16.0 + field + 10.0 + high.map_or(0.0, |h| h + 10.0) + button + 14.0;
    let which = Which::of(Tool::TemplateRename);
    let spec = tool_window::Spec {
        size: vec2(WIDTH, height),
        least: vec2(WIDTH, height),
        // Outside a show the name can be typed at once.
        takes_keys: renamer.keys,
        ..Tool::TemplateRename.spec()
    };
    let title = words::rename_title(&renamer.name);
    let (mut open, mut rename, mut cancel) = (true, false, false);
    let shown = tool_window::show_in(
        ctx,
        &mut state.frames,
        OWNER,
        which,
        spec,
        &title,
        room,
        &mut open,
        |ui| {
            // Typed in, the box has its keys: Esc ends it (and panics) and Return renames.
            if renamer.typing {
                cancel = ui.input(|i| i.key_pressed(Key::Escape));
                rename = ui.input(|i| i.key_pressed(Key::Enter));
            } else {
                take_keys(ui, keys_for, taken);
            }
            note_place(ui, false, &mut state.floats);
            let whole = super::settings::inside(ui);
            let look = Look::from(ui);
            ui.painter().rect_filled(whole, 0.0, look.window);
            let left = whole.left() + 20.0;
            let mut top = whole.top() + 16.0;
            let at = Rect::from_min_size(pos2(left, top), vec2(INNER, field));
            let typed = placed(ui, at, |ui| {
                controls::field(
                    ui,
                    &mut renamer.text,
                    INNER,
                    Size::Regular,
                    words::NEW_NAME,
                    "",
                )
            });
            if std::mem::take(&mut renamer.caret) {
                super::cue_list::select_all(ui.ctx(), typed.id);
                typed.request_focus();
            }
            renamer.typing = typed.has_focus();
            top += field + 10.0;
            if let (Some(text), Some(h)) = (&said, high) {
                let at = Rect::from_min_size(pos2(left, top), vec2(INNER, h));
                message(ui, at, text, look.red);
                top += h + 10.0;
            }
            let mut right = left + INNER;
            let can = ready && !renamer.text.is_empty();
            let ok = Button::new(words::RENAME).default_button(true);
            rename |= from_right(ui, &mut right, top, ok, can);
            cancel |= from_right(ui, &mut right, top, Button::new(strings::CANCEL), true);
            rename &= can;
        },
    );
    if !open || cancel {
        state.renamer = None;
        rename = false;
    }
    (shown.escapes, rename)
}

/// A button whose right edge is `right`, which then moves to where the next one ends.
fn from_right(ui: &mut Ui, right: &mut f32, top: f32, button: Button<'_>, on: bool) -> bool {
    let size = button.fitting(ui);
    let at = Rect::from_min_size(pos2(*right - size.x, top), size);
    *right = at.left() - 10.0;
    put(ui, at, button, on)
}

/// A button at its place; whether it was pressed.
pub(super) fn put(ui: &mut Ui, at: Rect, button: Button<'_>, on: bool) -> bool {
    placed(ui, at, |ui| {
        if !on {
            ui.disable();
        }
        button.show(ui).clicked()
    })
}

fn placed<R>(ui: &mut Ui, at: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    // A child of its own, which takes no room from what holds it: that is laid out already.
    add(&mut ui.new_child(UiBuilder::new().max_rect(at)))
}

/// What is under a question is off until that is answered.
fn enabled<R>(ui: &mut Ui, at: Rect, on: bool, add: impl FnOnce(&mut Ui) -> R) -> R {
    placed(ui, at, |ui| {
        if !on {
            ui.disable();
        }
        add(ui)
    })
}

/// Red words of 12 points, wrapped.
fn message_job(text: &str, colour: Color32, width: f32) -> egui::text::LayoutJob {
    egui::text::LayoutJob::simple(text.to_owned(), FontId::proportional(12.0), colour, width)
}

fn message(ui: &mut Ui, at: Rect, text: &str, colour: Color32) {
    let galley = ui
        .painter()
        .layout_job(message_job(text, colour, at.width()));
    ui.painter().galley(at.min, galley, colour);
    ui.interact(at, ui.scope_id().with("template message"), Sense::hover())
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
}

/// What a template window or the save sheet shows.
struct Contents<'a> {
    mode: Mode,
    items: &'a [Item],
    selection: Option<&'a Choice>,
    message: Option<&'a str>,
    /// An engine answers and nothing is on its way.
    ready: bool,
    /// A copy can be asked for: a file dialog takes the keys, which in a show are the show's.
    exports: bool,
}

impl Contents<'_> {
    /// What a tile's menu holds: the words, whether it can be done now, and what it asks for.
    /// Lines part what opens, changes and looks at the file.
    fn menu(&self, item: &Item) -> Vec<Vec<(&'static str, bool, Asked)>> {
        let name = || item.choice.name().unwrap_or_default().to_owned();
        let named = item.choice != Choice::Blank;
        let open = Asked::Open(item.choice.clone());
        let mut parts = vec![vec![(
            words::LAUNCHER_CREATE,
            self.ready && item.valid,
            open,
        )]];
        if self.mode == Mode::Manage {
            let default = Asked::Default(item.choice.clone());
            let delete = strings::action(Action::Delete);
            parts.push(vec![
                (words::SET_DEFAULT, self.can_be_default(item), default),
                (words::RENAME, self.ready && named, Asked::Rename(name())),
                (delete, self.ready && named, Asked::Delete(name())),
            ]);
        }
        let copies = self.exports && named && item.valid;
        parts.push(vec![
            (words::REVEAL, named, Asked::Reveal(name())),
            (words::EXPORT, copies, Asked::Export(name())),
        ]);
        parts
    }

    fn can_be_default(&self, item: &Item) -> bool {
        self.ready && item.valid && !item.default
    }
}

/// The room between the parts of a template window, one under the other.
const GAP: f32 = 8.0;

/// The tiles over the message and the row of buttons, with the save sheet's name field (`name`,
/// and whether it takes the caret now).
fn contents(
    ui: &mut Ui,
    inner: Rect,
    what: &Contents<'_>,
    name: Option<(&mut String, bool)>,
) -> Option<Asked> {
    let look = Look::from(ui);
    let mut asked = None;
    let line = controls::label_line(&controls::font(Size::Regular));
    let label = |ui: &mut Ui, at: Pos2, text: &str| {
        let at = Rect::from_min_size(at, vec2(inner.width(), line));
        placed(ui, at, |ui| {
            let font = controls::font(Size::Regular);
            controls::label(ui, text, font, Look::from(ui).label, None)
                .rect
                .width()
        })
    };
    let mut top = inner.top();
    if what.mode == Mode::Save {
        label(ui, inner.min, words::SAVE_REPLACE);
        top += line + GAP;
    }
    // From the foot up: the buttons, the caption over the name, the message.
    let row = inner.bottom() - Size::Regular.height();
    let mut foot = row - GAP;
    if what.mode == Mode::Save {
        label(ui, pos2(inner.left(), foot - line), words::SAVE_CAPTION);
        foot -= line + GAP;
    }
    if let Some(text) = what.message {
        let job = message_job(text, look.red, inner.width());
        let high = ui.painter().layout_job(job).size().y;
        let at = Rect::from_min_max(pos2(inner.left(), foot - high), pos2(inner.right(), foot));
        message(ui, at, text, look.red);
        foot -= high + GAP;
    }
    let tiles = Rect::from_min_max(pos2(inner.left(), top), pos2(inner.right(), foot.max(top)));
    if let Some(one) = grid(ui, tiles, what) {
        asked = Some(one);
    }
    let item = (what.items.iter()).find(|i| Some(&i.choice) == what.selection);
    let named = (item.and_then(|i| i.choice.name())).filter(|_| what.ready);
    let mut right = inner.right();
    match what.mode {
        Mode::New => {
            let can = what.ready && item.is_some_and(|i| i.valid);
            if from_right(ui, &mut right, row, Button::new(words::SELECT), can) {
                asked = Some(Asked::Accept);
            }
            if from_right(ui, &mut right, row, Button::new(strings::CANCEL), true) {
                asked = Some(Asked::Cancel);
            }
        }
        Mode::Manage => {
            let delete = strings::action(Action::Delete);
            let name = named.unwrap_or_default().to_owned();
            for (text, on, what) in [
                (words::DONE, true, Asked::Cancel),
                (words::RENAME, named.is_some(), Asked::Rename(name.clone())),
                (delete, named.is_some(), Asked::Delete(name)),
            ] {
                if from_right(ui, &mut right, row, Button::new(text), on) {
                    asked = Some(what);
                }
            }
            let button = Button::new(words::SET_DEFAULT);
            let at = Rect::from_min_size(pos2(inner.left(), row), button.fitting(ui));
            let can = item.filter(|i| what.can_be_default(i));
            if put(ui, at, button, can.is_some()) {
                asked = can.map(|i| Asked::Default(i.choice.clone()));
            }
        }
        Mode::Save => {
            let (text, caret) = name?;
            let can = what.ready && !text.is_empty();
            let save = Button::new(strings::SAVE).default_button(true);
            let mut accept = from_right(ui, &mut right, row, save, can);
            if from_right(ui, &mut right, row, Button::new(strings::CANCEL), true) {
                asked = Some(Asked::Cancel);
            }
            let high = Size::Regular.height();
            let beside = label(
                ui,
                pos2(inner.left(), row + (high - line) / 2.0),
                words::NAME,
            );
            let left = inner.left() + beside + 10.0;
            let at = Rect::from_min_max(pos2(left, row), pos2(right, row + high));
            let field = placed(ui, at, |ui| {
                controls::field(ui, text, at.width(), Size::Regular, words::NAME, "")
            });
            if caret {
                // After what a pick put there, as AppKit leaves it.
                let mut state = egui::TextEdit::load_state(ui.ctx(), field.id).unwrap_or_default();
                let end = egui::text::CCursor::new(text.chars().count());
                let end = egui::text::CCursorRange::one(end);
                state.cursor.set_char_range(Some(end));
                egui::TextEdit::store_state(ui.ctx(), field.id, state);
                field.request_focus();
            }
            accept |= can && questions::return_pressed(ui);
            if accept {
                asked = Some(Asked::Accept);
            }
        }
    }
    asked
}

/// The save sheet: the question's text is the name typed or picked, `new` its first pass.
pub(super) fn save_sheet(
    ui: &mut Ui,
    saver: &mut Saver,
    text: &mut String,
    new: &mut bool,
) -> Option<Reply> {
    let size = vec2(ui.available_width(), SAVE_HEIGHT - 32.0);
    let (inner, _) = ui.allocate_exact_size(size, Sense::hover());
    let before = text.clone();
    let selection = (saver.items.iter())
        .find(|i| i.choice.name() == Some(text.as_str()))
        .map(|i| i.choice.clone());
    let asking = saver.replacing.clone();
    let said = saver.said.as_ref().map(|s| s.text.as_str());
    let what = Contents {
        mode: Mode::Save,
        items: &saver.items,
        selection: selection.as_ref(),
        message: said.or(saver.warning.as_deref()),
        ready: saver.ready,
        exports: false,
    };
    let caret = std::mem::take(new);
    let asked = enabled(ui, inner, asking.is_none(), |ui| {
        contents(ui, inner, &what, Some((text, caret)))
    })
    .filter(|_| asking.is_none());
    if *text != before {
        saver.said = None;
    }
    if let Some(name) = asking {
        let kind = Kind::ReplaceTemplate { name: name.clone() };
        // Its Esc is its own Cancel: the sheet stays.
        return match questions::sheet(
            ui.ctx(),
            Asks::Question,
            inner.expand2(vec2(20.0, 16.0)),
            &kind,
        )? {
            Reply::Yes => {
                saver.replacing = None;
                saver.storing = Some((name, true));
                Some(Reply::Yes)
            }
            _ => {
                saver.replacing = None;
                None
            }
        };
    }
    match asked? {
        Asked::Accept => {
            saver.storing = Some((text.clone(), false));
            Some(Reply::Yes)
        }
        Asked::Cancel => Some(Reply::No),
        Asked::Pick(choice) => {
            if let Some(name) = choice.name() {
                name.clone_into(text);
                saver.said = None;
                // The press took the caret from the name.
                *new = true;
            }
            None
        }
        _ => None,
    }
}

impl Saver {
    /// The replace question is up over the sheet, and Esc is its.
    pub(super) fn is_asking(&self) -> bool {
        self.replacing.is_some()
    }
}

/// The save sheet's size, the Mac's.
pub(super) const SAVE_WIDTH: f32 = 634.0;
const SAVE_HEIGHT: f32 = 440.0;

/// A tile's size and the room round each.
const TILE: egui::Vec2 = vec2(92.0, 124.0);
const SPACING: f32 = 12.0;

/// The tiles in a bordered box, wrapped to its width; when they do not fit they scroll, with a bar
/// that says so. What was asked for by a press on one, or in its menu.
fn grid(ui: &mut Ui, at: Rect, what: &Contents<'_>) -> Option<Asked> {
    let look = Look::from(ui);
    let inside = at.shrink(1.0);
    ui.painter().rect(
        at,
        0.0,
        look.well,
        Stroke::new(1.0, look.line),
        egui::StrokeKind::Inside,
    );
    let mut pressed = None;
    placed(ui, inside, |ui| {
        always_barred(ui);
        // The bar's room is kept free of tiles without it too, so its coming moves none.
        let width = ui.available_width() - ui.spacing().scroll.allocated_width();
        ScrollArea::vertical()
            .id_salt("templates")
            .auto_shrink(false)
            .show(ui, |ui| {
                let step = TILE + vec2(SPACING, SPACING);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let columns = (((width - SPACING) / step.x).floor() as usize).max(1);
                let rows = what.items.len().div_ceil(columns);
                let size = vec2(width, SPACING + rows as f32 * step.y);
                let (space, _) = ui.allocate_exact_size(size, Sense::hover());
                for (i, item) in what.items.iter().enumerate() {
                    let (column, row) = (i % columns, i / columns);
                    let corner = space.min
                        + vec2(SPACING, SPACING)
                        + vec2(column as f32 * step.x, row as f32 * step.y);
                    // An unusable file can be renamed or deleted, never opened; Blank cannot be
                    // replaced.
                    let usable = match what.mode {
                        Mode::New => item.valid,
                        Mode::Manage => true,
                        Mode::Save => item.choice != Choice::Blank,
                    };
                    let on = Some(&item.choice) == what.selection;
                    let rect = Rect::from_min_size(corner, TILE);
                    if let Some(one) = tile(ui, &look, rect, item, on, usable, what) {
                        pressed = Some(one);
                    }
                }
            });
    });
    pressed
}

/// Scroll bars here are seen for as long as there is more than fits, not only under the pointer.
pub(super) fn always_barred(ui: &mut Ui) {
    let scroll = &mut ui.spacing_mut().scroll;
    *scroll = egui::style::ScrollStyle {
        fade: scroll.fade,
        ..egui::style::ScrollStyle::solid()
    };
    // The handle's own colour is nearly the ground's in light.
    let handle = Look::from(ui).faint;
    let widgets = &mut ui.visuals_mut().widgets;
    for state in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        state.bg_fill = handle;
    }
}

/// `name` on two lines of what `fits`: broken after a space, `-` or `_` where that holds all of
/// it, else with both lines filled. What is too long loses its middle, so that its end tells it
/// from others that start alike.
fn two_lines(name: &str, fits: impl Fn(&str) -> bool) -> Vec<String> {
    if fits(name) {
        return vec![name.to_owned()];
    }
    let ends = |all: &str| -> Vec<usize> {
        let taken = name
            .char_indices()
            .filter(|(_, c)| all.is_empty() || all.contains(*c));
        taken.map(|(i, c)| i + c.len_utf8()).collect()
    };
    let (anywhere, breaks) = (ends(""), ends(" -_"));
    let split = |places: &[usize]| {
        let head = |at: &&usize| fits(name.get(..**at).unwrap_or_default().trim_end());
        let at = places.iter().rev().find(head).copied().unwrap_or(0);
        let (first, rest) = name.split_at_checked(at).unwrap_or(("", name));
        (first.trim_end().to_owned(), rest)
    };
    for places in [&breaks, &anywhere] {
        let (first, rest) = split(places);
        if !first.is_empty() && fits(rest.trim_start()) {
            return vec![first, rest.trim_start().to_owned()];
        }
    }
    let (first, rest) = split(&anywhere);
    let end = anywhere.iter().find_map(|at| {
        let end = name.get(*at..).filter(|end| end.len() < rest.len())?;
        let end = format!("\u{2026}{}", end.trim_start());
        fits(&end).then_some(end)
    });
    vec![first, end.unwrap_or_else(|| "\u{2026}".to_owned())]
}

/// One template: its picture over its name, and its marks on lines of their own that a long name
/// never takes. What was asked for by a press on it, or in its menu.
#[allow(clippy::too_many_arguments)]
fn tile(
    ui: &mut Ui,
    look: &Look,
    rect: Rect,
    item: &Item,
    selected: bool,
    usable: bool,
    what: &Contents<'_>,
) -> Option<Asked> {
    let name = item.marked();
    let id = ui.scope_id().with(("template", item.choice.name()));
    // One that cannot be used has its menu still.
    let response = ui.interact(rect, id, Sense::click());
    let enabled = usable && ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, &name));
    if ui.is_rect_visible(rect) {
        let fade = |c: Color32| if usable { c } else { c.gamma_multiply(0.45) };
        let painter = controls::crisp(ui);
        if selected {
            painter.rect_filled(rect, 8.0, look.selection);
        }
        let ink = fade(if selected {
            look.on_selection
        } else {
            look.label
        });
        let icon = Rect::from_min_size(rect.min + vec2(20.0, 8.0), vec2(52.0, 52.0));
        let glyph = fade(match (selected, item.valid) {
            (true, _) => look.on_selection,
            (false, true) => look.label_dim,
            (false, false) => look.orange,
        });
        if !item.valid {
            super::launcher::draw_warning(&painter, icon, glyph);
        } else if item.choice == Choice::Blank {
            if let Some(texture) = super::about::texture(ui.ctx()) {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.image(texture.id(), icon, uv, fade(Color32::WHITE));
            }
        } else {
            written_page(&painter, icon, glyph);
        }
        let marks = item.marks();
        let mut top = rect.top() + 68.0;
        let font = FontId::proportional(12.0);
        let room = TILE.x - 4.0;
        // Two marks leave it one line.
        let title = if marks.len() < 2 {
            let wide = |s: &str| painter.layout_no_wrap(s.to_owned(), font.clone(), ink);
            two_lines(item.title(), |s| wide(s).size().x <= room).join("\n")
        } else {
            controls::middle_cut(&painter, item.title(), room, &font)
        };
        let marked = marks.into_iter().map(str::to_owned);
        for text in std::iter::once(title).chain(marked) {
            let mut job = egui::text::LayoutJob::simple(text, font.clone(), ink, f32::INFINITY);
            job.halign = Align::Center;
            if let Some(section) = job.sections.first_mut() {
                section.format.line_height = Some(15.0);
            }
            let galley = painter.layout_job(job);
            let high = galley.size().y;
            painter.galley(pos2(rect.center().x, top), galley, ink);
            top += high;
        }
    }
    let mut asked = None;
    if usable && (response.clicked() || response.secondary_clicked()) {
        asked = Some(Asked::Pick(item.choice.clone()));
    }
    if usable && response.double_clicked() && what.mode == Mode::New {
        asked = Some(Asked::Accept);
    }
    if what.mode != Mode::Save {
        response.context_menu(|ui| {
            controls::menu_rows(ui);
            for (at, part) in what.menu(item).into_iter().enumerate() {
                if at > 0 {
                    ui.add(egui::Separator::default().spacing(9.0));
                }
                for (text, on, one) in part {
                    if ui.add_enabled(on, egui::Button::new(text)).clicked() {
                        asked = Some(one);
                        ui.close();
                    }
                }
            }
        });
    }
    response.on_hover_text(name);
    asked
}

/// A page with a turned corner and lines of writing: a saved template.
fn written_page(painter: &egui::Painter, slot: Rect, colour: Color32) {
    let stroke = Stroke::new(2.0, colour);
    let page = Rect::from_center_size(slot.center(), vec2(34.0, 44.0));
    let fold = 11.0;
    let corner = pos2(page.right() - fold, page.top() + fold);
    painter.add(egui::Shape::closed_line(
        vec![
            page.left_top(),
            pos2(corner.x, page.top()),
            pos2(page.right(), corner.y),
            page.right_bottom(),
            page.left_bottom(),
        ],
        stroke,
    ));
    painter.line_segment([pos2(corner.x, page.top()), corner], stroke);
    painter.line_segment([corner, pos2(page.right(), corner.y)], stroke);
    for y in [20.0, 27.0, 34.0] {
        painter.hline(page.shrink(7.0).x_range(), page.top() + y, stroke);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ui::tool_window::tests::{drawn, key};
    use egui::{Event, Modifiers};

    /// A template window is never given the system's keys and stays over the others; the rename
    /// box is given them only where nothing is in Show Mode, which its opener says.
    #[test]
    fn the_template_windows_float_and_take_no_keys() {
        for tool in [
            Tool::TemplateChooser,
            Tool::TemplateManager,
            Tool::TemplateRename,
        ] {
            assert!(tool.spec().floats && !tool.spec().takes_keys, "{tool:?}");
        }
    }

    fn taken(events: Vec<Event>, over_launcher: bool) -> Vec<Press> {
        let mut taken = Taken::default();
        drawn(
            events,
            |_| {},
            |ui, view| {
                let front = Front::Main {
                    typing: false,
                    list: true,
                };
                let keys_for = (!over_launcher).then_some((view.doc, front, Doing::default()));
                take_keys(ui, keys_for, &mut taken);
            },
        );
        taken.presses
    }

    /// A key pressed in a template window of its own is the workspace's last in front: Space is
    /// GO and a cue's hotkey plays it. Over the launcher only Return means anything there.
    #[test]
    fn keys_pressed_in_a_template_window_are_the_shows() {
        let press = |k| vec![key(k, Modifiers::NONE)];
        assert_eq!(taken(press(Key::Space), false), [Press::GoKey(Key::Space)]);
        assert!(matches!(
            taken(press(Key::F5), false)[..],
            [Press::HotkeyDown(..)]
        ));
        assert!(taken(press(Key::Space), true).is_empty());
        let back = Press::Act(Action::TemplateReturn);
        assert_eq!(taken(press(Key::Enter), true), [back]);
    }

    /// The rename box typed in keeps its letters from the show, and Esc in it is a panic too;
    /// not typed in, as it opens in a show, Space is GO there.
    #[test]
    fn the_rename_box_keeps_only_what_is_typed_in_its_field() {
        for typing in [true, false] {
            let mut state = State {
                renamer: Some(Renamer {
                    name: "House".into(),
                    text: "House".into(),
                    said: None,
                    keys: typing,
                    caret: false,
                    typing,
                }),
                ..State::default()
            };
            let mut taken = Taken::default();
            let mut escapes = 0;
            drawn(
                vec![
                    key(Key::Space, Modifiers::NONE),
                    key(Key::Escape, Modifiers::NONE),
                ],
                |_| {},
                |ui, view| {
                    let front = Front::Main {
                        typing: false,
                        list: true,
                    };
                    let keys_for = Some((view.doc, front, Doing::default()));
                    let ctx = ui.ctx().clone();
                    escapes =
                        rename_box(&ctx, &mut state, Rect::NOTHING, true, keys_for, &mut taken).0;
                },
            );
            assert_eq!(escapes, 1);
            assert_eq!(taken.presses.is_empty(), typing);
            assert_eq!(
                state.renamer.is_none(),
                typing,
                "Esc cancels only its typing"
            );
        }
    }

    /// What a refusal says: our words for what the engine's code means, its own for a bad name.
    #[test]
    fn a_refusal_names_the_template_not_a_workspace() {
        let refused = |code| {
            Failure::Engine(openlab_core::protocol::ErrorBody {
                code,
                message: "a name cannot hold \"/\"".into(),
                ..serde_json::from_str(r#"{"code":"io","message":""}"#).unwrap()
            })
        };
        let said = words::failure(&refused(ErrorCode::BadRequest));
        assert_eq!(
            said,
            "That name cannot be used. A name cannot hold \u{201c}/\u{201d}."
        );
        for code in [
            ErrorCode::NotFound,
            ErrorCode::AlreadyOpen,
            ErrorCode::BadShowFile,
        ] {
            let said = words::failure(&refused(code));
            assert!(said.contains("template"), "{said}");
        }
    }

    /// Lines break between words where that holds the name; one too long fills both and keeps its end.
    #[test]
    fn a_name_is_broken_at_words_and_a_long_one_fills_both_lines() {
        let lines = |name: &str| two_lines(name, |s| s.chars().count() <= 14);
        for (name, shown) in [
            ("House", vec!["House"]),
            ("Main House Stage", vec!["Main House", "Stage"]),
            (
                "Regional Touring Production of the Season 2026",
                vec!["Regional Touri", "\u{2026}e Season 2026"],
            ),
            ("tour_final_v2_2026_b", vec!["tour_final_v2_", "2026_b"]),
            (
                "Weihnachtsm\u{e4}rchenproduktion2026",
                vec!["Weihnachtsm\u{e4}rc", "\u{2026}roduktion2026"],
            ),
        ] {
            assert_eq!(lines(name), shown);
        }
        // Nothing fits: no panic, and no endless line.
        assert_eq!(two_lines("House", |_| false).len(), 2);
    }

    /// A template is found by the name the engine lists, however its file spells it.
    #[test]
    fn a_templates_file_is_the_one_listed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Cafe\u{301}.OPENLAB");
        std::fs::write(&file, "").unwrap();
        let found = file_of(dir.path(), "Caf\u{e9}");
        assert_eq!(found.canonicalize().unwrap(), file.canonicalize().unwrap());
        let none = dir.path().join("House.openlab");
        assert_eq!(file_of(dir.path(), "House"), none);
    }
}
