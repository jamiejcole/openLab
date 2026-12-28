// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's windows. Every frame reads the workspaces from the [`Client`] and draws them; what
//! the operator asks for is collected while drawing ([`window::Do`]) and carried out after it.
//! Nothing is drawn before the engine says it is so.

mod about;
pub mod actions;
mod alarm;
mod ask_strip;
mod audio_inputs;
mod awaited;
pub mod carry;
pub mod cart;
pub mod connect;
pub mod controls;
mod cue_fonts;
pub mod cue_list;
mod curve;
pub mod desktop;
mod dropped;
pub mod effect_window;
pub mod files;
mod find;
pub mod first_frames;
mod font_book;
mod footer;
pub mod format;
mod help;
mod icons;
pub mod inspector;
pub mod keys;
mod launcher;
mod leave;
pub mod list_window;
mod load_bar;
mod log;
mod masthead;
mod matrix;
mod menu_highlight;
mod menus;
mod midi;
mod missing_files;
mod notes_notice;
mod open;
mod path_canvas;
mod perform;
pub mod preferences;
mod press;
mod qlab_import;
pub mod questions;
mod related;
pub mod remote_stills;
mod remote_strip;
mod row_menu;
pub mod self_check;
pub mod sent;
pub mod settings;
mod show_files;
pub mod show_hold;
mod show_tools;
mod sidebar;
mod spoken;
mod stand_back;
pub mod status;
mod styled_text;
pub mod svg;
pub mod templates;
pub mod theme;
pub mod timecode_status;
pub mod tool_window;
mod toolbar;
mod toolbox;
pub mod transport;
mod typing;
pub mod update_notice;
pub mod warnings;
mod waveform;
pub mod window;
pub mod window_icon;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, CentralPanel, Context, Frame, Panel, UserAttentionType, ViewportCommand, ViewportId,
};
use openlab_core::protocol::Request;
use openlab_core::{Cue, CueId};

use crate::client::{Answer, Call, Client, ClientEvent, Doc, DocKey};
use crate::prefs::Prefs;
use crate::recent_check::{Reach, RecentCheck};
use crate::session::Waker;
use crate::strings;
use crate::updates::{Updates, World};
use actions::Action;
use files::{Picker, Wanted};
use keys::{Place, Press};
use leave::Leaving;
use questions::{Kind, Question};
use theme::Look;
use window::{Do, MIN_SIZE, View, Window};

/// What to do with an answer that belongs to no window, or to one.
type AppThen = Box<dyn FnOnce(&mut App, Answer)>;

/// What is done with a path chosen in a dialog.
type PathThen = Box<dyn FnOnce(&mut App, PathBuf)>;

/// What the system's first window shows. It lives as long as the app and draws all the others, so
/// it cannot close with its show: it hides then, and each other show keeps the window it has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum First {
    /// The launcher, while no workspace is open.
    Launcher,
    /// The workspace that opened over the launcher; `None`: one still to open.
    Show(Option<DocKey>),
    /// Nothing: its show went while others were open.
    Hidden,
}

/// What a file dialog is for.
enum Purpose {
    Open,
    SaveAs {
        doc: DocKey,
        leaving: bool,
    },
    Media {
        doc: DocKey,
        cue: CueId,
    },
    /// What is done with the path is the asker's.
    Then(PathThen),
}

/// An action held back until the typed fields it must have are drawn and sent.
struct AfterTyping {
    /// The workspaces whose windows are still to be drawn.
    waiting: Vec<DocKey>,
    key: Option<DocKey>,
    action: Action,
    /// How many refusals each workspace had before its typing was ended.
    since: Vec<(DocKey, u64)>,
}

/// A Save, Close or Quit held back until the engine has answered what was typed before it.
struct AfterAnswers {
    since: Vec<(DocKey, u64)>,
    /// The last message it waits for, and when it was asked for.
    last: u64,
    at: f64,
    key: Option<DocKey>,
    action: Action,
}

pub struct App {
    pub client: Client,
    prefs: Prefs,
    picker: Picker,
    reveal_file: Box<dyn FnMut(String)>,
    open_file: Box<dyn FnMut(String)>,
    wake: Waker,
    windows: Vec<Window>,
    pending: Vec<(Call, AppThen)>,
    /// Help items looking at the disk: what each has to say, if anything.
    help_looks: Vec<help::Look>,
    /// Files and folders dropped, until they have been read and made into cues.
    drops: Vec<dropped::Reading>,
    drop_reader: crate::folder_drop::Reader,
    dialog: Option<(mpsc::Receiver<Option<PathBuf>>, Purpose)>,
    /// Asked one at a time per window; with no window, over the first.
    questions: VecDeque<(Option<DocKey>, Question)>,
    alarm: Option<alarm::Shown>,
    /// The alarm shown that a screen reader has been told of.
    alarm_told: Option<alarm::Shown>,
    /// Notes that could not be stored, until the operator puts each away.
    notes_notices: Vec<notes_notice::Notice>,
    /// Those of them that are in no file either.
    notes_unkept: Vec<notes_notice::Unkept>,
    leaving: Option<Leaving>,
    /// A save, close, quit or Show Mode that waits for typed fields to be drawn once more.
    after_typing: Option<AfterTyping>,
    after_answers: Vec<AfterAnswers>,
    /// What [`AfterTyping::since`] was, while its action is carried out.
    typed_since: Vec<(DocKey, u64)>,
    /// The action being carried out has had its wait for what was typed.
    waited: bool,
    /// The session is over: the windows close.
    ended: bool,
    /// The first window has been fitted to its monitor, once the system said how large it is.
    fitted: bool,
    /// Files to open once an engine answers: from the command line or a second instance.
    to_open: Vec<PathBuf>,
    handed: Option<mpsc::Receiver<Vec<PathBuf>>>,
    /// The window to show in front: its workspace was asked for again.
    bring_forward: Option<DocKey>,
    /// Workspaces being opened.
    opening: usize,
    /// The keys held down and what each started.
    held: keys::Held,
    /// The first of the cues this app copied last. What pastes a cue is greyed by it, and until
    /// there is one: the system's clipboard is not read every frame to know whether it holds cues.
    copied: Option<Box<Cue>>,
    started: Instant,
    clock: Clock,
    /// The launcher is shown beside the open workspaces (Window > Launcher Window).
    launcher_open: bool,
    /// The launcher's tab, and what is selected in its lists.
    launcher_chosen: launcher::Chosen,
    /// The workspace templates, and the windows about them.
    templates: templates::State,
    /// Whether the recent workspaces' files are there, and the list last looked at; none
    /// while the launcher is not shown, so it looks again each time it shows.
    recent_check: RecentCheck,
    launcher_checked: Option<Vec<String>>,
    /// The recents the launcher last listed, and whether each was unreachable: a change takes
    /// away a notice about the list as it was.
    launcher_listed: Vec<(String, bool)>,
    /// The recent workspace whose disk did not answer when it was opened from the launcher.
    pub(super) launcher_notice: Option<String>,
    /// What the system's first window shows.
    first: First,
    /// The Preferences window, one for the app.
    pub preferences: preferences::Shared,
    /// The Timecode Status window and its monitor, one for the app.
    pub timecode_status: timecode_status::Shared,
    /// The workspaces' windows last in front: the keys pressed in the Timecode Status window or
    /// its monitor are the one's most recently in front.
    fronts: tool_window::Fronts,
    /// The launch choice has been carried out, once an engine answered.
    launched: bool,
    /// Which open workspace a file asked for is, while that is found out.
    seeking: Option<mpsc::Receiver<Option<DocKey>>>,
    /// Saved workspaces the launch is reopening, and why those that could not be were not.
    restoring: Vec<String>,
    not_restored: Vec<String>,
    /// Workspaces just opened whose open cue waits for their show to arrive.
    open_cues: Vec<open::OpenCueWait>,
    /// The Connect to Show window, one for the app.
    pub connect: connect::State,
    /// Shows joined after the operator gave up on them: left again as soon as they are here.
    unwanted: Vec<openlab_core::protocol::DocId>,
    /// Windows on other computers' shows being closed, and since when: what was typed there goes
    /// first.
    leaving_remotes: Vec<(DocKey, f64)>,
    /// A quit began to wait for other computers' answers then.
    quit_since: Option<f64>,
    /// Why another computer's show closed here by itself, until it is dismissed.
    remote_ended: Option<alarm::Shown>,
    told: stand_back::Told,
    /// Whether a newer version is out, and what the launcher shows of it.
    pub updates: Updates,
    launcher_update: update_notice::Seen,
    /// What the system is asked for while a show runs.
    pub hold: show_hold::Hold,
    /// This computer's desktops, black behind the stages or as they were: left alone until `main` gives the system's.
    pub desktop: desktop::Blackout,
    /// The keys held in the window in front as it was last drawn: Ctrl and Alt held while
    /// opening skip an open cue.
    modifiers: egui::Modifiers,
}

/// The computer's steady clock in milliseconds ([`openlab_adapters::steady_ms`]; tests give another).
pub type Clock = Box<dyn Fn() -> Option<u64>>;

/// What [`App::new`] is given.
pub struct Setup {
    pub clock: Clock,
    pub client: Client,
    pub prefs: Prefs,
    pub picker: Picker,
    pub wake: Waker,
    pub open: Vec<PathBuf>,
    /// Where a newer version is looked for. Not the real one in a test: that goes online.
    pub updates: World,
    /// Paths from instances started after this one.
    pub handed: Option<mpsc::Receiver<Vec<PathBuf>>>,
}

impl App {
    pub fn new(mut setup: Setup) -> Self {
        if (setup.clock)().is_some() {
            setup.client.times_are_steady();
        }
        let launcher_first = setup.open.is_empty();
        let recent_check = RecentCheck::new(Arc::clone(&setup.wake));
        let drop_reader = crate::folder_drop::Reader::new(Arc::clone(&setup.wake));
        Self {
            client: setup.client,
            prefs: setup.prefs,
            picker: setup.picker,
            reveal_file: Box::new(inspector::basics::reveal_file),
            open_file: Box::new(inspector::basics::open_file),
            wake: setup.wake,
            windows: Vec::new(),
            pending: Vec::new(),
            help_looks: Vec::new(),
            drops: Vec::new(),
            drop_reader,
            dialog: None,
            questions: VecDeque::new(),
            alarm: None,
            alarm_told: None,
            notes_notices: Vec::new(),
            notes_unkept: Vec::new(),
            leaving: None,
            after_typing: None,
            after_answers: Vec::new(),
            typed_since: Vec::new(),
            waited: false,
            ended: false,
            fitted: false,
            to_open: setup.open,
            handed: setup.handed,
            bring_forward: None,
            opening: 0,
            held: keys::Held::default(),
            copied: None,
            started: Instant::now(),
            clock: setup.clock,
            launcher_open: false,
            launcher_chosen: launcher::Chosen::default(),
            templates: templates::State::default(),
            recent_check,
            launcher_checked: None,
            launcher_listed: Vec::new(),
            launcher_notice: None,
            first: if launcher_first {
                First::Launcher
            } else {
                First::Show(None)
            },
            preferences: preferences::Shared::default(),
            timecode_status: timecode_status::Shared::default(),
            fronts: tool_window::Fronts::default(),
            launched: false,
            seeking: None,
            restoring: Vec::new(),
            not_restored: Vec::new(),
            open_cues: Vec::new(),
            connect: connect::State::default(),
            unwanted: Vec::new(),
            leaving_remotes: Vec::new(),
            quit_since: None,
            remote_ended: None,
            told: stand_back::Told::default(),
            updates: Updates::new(setup.updates),
            launcher_update: update_notice::Seen::default(),
            hold: show_hold::Hold::default(),
            desktop: desktop::Blackout::default(),
            modifiers: egui::Modifiers::default(),
        }
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    pub fn window_mut(&mut self, key: DocKey) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.key == key)
    }

    /// The question a window, or the launcher, waits with.
    pub fn question(&self) -> Option<&Question> {
        self.questions.front().map(|(_, q)| q)
    }

    /// The first window, made at the default size before the monitor is known, is made smaller
    /// and centred when that size does not fit on it (a 1024 x 768 screen).
    fn fit_first_window(&mut self, ctx: &Context) {
        if self.fitted {
            return;
        }
        let (monitor, inner) = ctx.input_for(ViewportId::ROOT, |i| {
            let v = i.viewport();
            (v.monitor_size, v.inner_rect.map(|r| r.size()))
        });
        let (Some(monitor), Some(inner)) = (monitor, inner) else {
            return;
        };
        self.fitted = true;
        if let Some((size, corner)) = window::fit(inner, Some(monitor)) {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::OuterPosition(corner));
        }
    }

    pub fn has_ended(&self) -> bool {
        self.ended
    }

    fn now(&self) -> f64 {
        match (self.clock)() {
            Some(ms) => ms as f64 / 1000.0,
            None => self.started.elapsed().as_secs_f64(),
        }
    }

    fn then(&mut self, call: Call, then: impl FnOnce(&mut Self, Answer) + 'static) {
        self.pending.push((call, Box::new(then)));
    }

    /// Tells of something that went wrong: by a dialog, unless a show may be running, then in
    /// every window's footer.
    fn problem(&mut self, doc: Option<DocKey>, title: &'static str, text: String) {
        let showing: Vec<DocKey> = self
            .client
            .docs()
            .iter()
            .filter(|d| d.show_mode() && !d.is_remote())
            .map(|d| d.key)
            .collect();
        if showing.is_empty() {
            let question = Question::new(Kind::Problem { title, text });
            self.questions.push_back((doc, question));
        } else {
            for key in showing {
                if let Some(doc) = self.client.doc_mut(key) {
                    doc.notice(format!("{title}. {text}"));
                }
            }
        }
    }

    /// Takes in what came from the engine, the dialogs and other instances.
    fn take_in(&mut self, ctx: &Context) {
        let now = self.now();
        self.client.pump(now);
        for event in self.client.take_events() {
            self.event(ctx, event);
        }
        self.send_typed_before_show_mode(ctx);
        let (answered, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .map(|(call, then)| (call.take(), call, then))
            .partition(|(answer, ..)| answer.is_some());
        self.pending = waiting.into_iter().map(|(_, c, t)| (c, t)).collect();
        for (answer, _, then) in answered {
            if let Some(answer) = answer {
                then(self, answer);
            }
        }
        self.take_help_looks(ctx);
        self.take_drops(ctx);
        self.follow_desktops(ctx);
        if let Some((dialog, purpose)) = self.dialog.take() {
            match dialog.try_recv() {
                Ok(Some(path)) => self.chosen(path, purpose),
                Err(mpsc::TryRecvError::Empty) => self.dialog = Some((dialog, purpose)),
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    if matches!(purpose, Purpose::SaveAs { leaving: true, .. }) {
                        self.leaving = None;
                    }
                }
            }
        }
        let handed: Vec<PathBuf> = self
            .handed
            .as_ref()
            .map(|h| h.try_iter().flatten().collect())
            .unwrap_or_default();
        if !handed.is_empty() {
            self.to_open.extend(handed);
            ctx.send_viewport_cmd_to(self.viewport(0), ViewportCommand::Focus);
        }
        if self.client.is_connected() && !self.client.is_reattaching() {
            if !self.launched {
                self.launch();
            }
            for path in std::mem::take(&mut self.to_open) {
                self.open(path, None);
            }
        }

        self.leave_unwanted();
        self.leave_remotes(ctx);
        self.forget_left();
        let showing = self.connect_blocked();
        for doc in self.client.docs() {
            if !self.windows.iter().any(|w| w.key == doc.key) && !self.is_unwanted(doc.id) {
                // The path of another computer's show names no file of this one.
                let path = doc.store.document.path.as_deref();
                let layout = self.prefs.layout(path.filter(|_| !doc.is_remote()));
                let mut window = Window::new(doc, layout);
                window.behind = showing && doc.is_remote();
                window.related.on = self.prefs.highlights(doc.store.workspace().id);
                self.windows.push(window);
                // The workspace that was asked for is what the operator is after.
                self.launcher_open = false;
            }
        }
        // Notes being typed in a workspace that went are its window's no more.
        for at in 0..self.windows.len() {
            let gone = (self.windows.get_mut(at)).filter(|w| self.client.doc(w.key).is_none());
            if let Some(notes) = gone.and_then(|w| inspector::take_notes(&mut w.inspector)) {
                self.notes_lost(None, strings::NOTES_WORKSPACE_GONE.to_owned(), notes);
            }
        }
        self.keep_notes_again(ctx);
        let client = &self.client;
        self.windows.retain(|w| client.doc(w.key).is_some());
        self.questions
            .retain(|(doc, _)| doc.is_none_or(|key| client.doc(key).is_some()));
        // Show Mode has nothing over the show, and what is locked is not deleted: the question
        // before a delete nobody could undo ends as its Cancel would.
        self.questions.retain(|(doc, question)| {
            let locked = doc
                .and_then(|key| client.doc(key))
                .is_some_and(Doc::edit_locked);
            !(question.is_final_delete() && locked)
        });
        // Show Mode leaves no sheet up that could change the show, and whose Space is not GO.
        self.questions.retain(|(doc, question)| {
            let doc = doc.and_then(|key| client.doc(key));
            let edits = question.takes_keys() || matches!(question.kind, Kind::SaveTemplate(_));
            !(edits && doc.is_some_and(Doc::show_mode))
        });
        self.place_first_window(ctx);
        if let Some(found) = self.seeking.as_ref().and_then(|s| s.try_recv().ok()) {
            self.seeking = None;
            self.bring_forward = found.filter(|key| self.client.doc(*key).is_some());
        }
        if showing && let Some(ended) = self.remote_ended.take() {
            self.tell_shows(&ended);
        }
        if let Some(key) = self.bring_forward.take() {
            self.focus(ctx, key);
        }
        self.follow_templates();
        self.typed_answered(ctx);
        self.open_cues_next();
        self.restored();
        self.leave_next(ctx);
        self.note_open_files();
        self.tell_stages();
        self.hold_show();
        self.follow_updates(ctx);

        if let Some(wait) = self.client.next_wake() {
            ctx.request_repaint_after(Duration::from_secs_f64(wait.clamp(0.01, 60.0)));
        }
    }

    fn event(&mut self, ctx: &Context, event: ClientEvent) {
        match event {
            ClientEvent::Ready { offer_recovery } => {
                if self.client.docs().is_empty() {
                    self.alarm = None;
                    if offer_recovery {
                        self.recover(true);
                    }
                }
            }
            ClientEvent::Alarm(alarm) => {
                let (headline, text) = strings::alarm(&alarm);
                self.alarm = Some(alarm::Shown {
                    headline: headline.to_owned(),
                    text,
                });
                // Cue hotkeys held for the engine that is gone mean nothing to the next.
                self.held.clear();
                self.call_attention(ctx);
            }
            ClientEvent::Reattached(found) => {
                self.alarm = Some(alarm::Shown {
                    headline: strings::RESTARTED.to_owned(),
                    text: strings::reattached(&found),
                });
                self.call_attention(ctx);
            }
            ClientEvent::RemoteEnded { show, host, reason } => {
                // This computer joined it again: its window is there.
                if reason != openlab_core::protocol::RemoteEnd::Replaced {
                    let (headline, text) = strings::collab::ended(&show, &host, reason);
                    let ended = alarm::Shown { headline, text };
                    if self.connect_blocked() {
                        self.tell_shows(&ended);
                    } else {
                        self.remote_ended = Some(ended);
                    }
                }
            }
            ClientEvent::Failed(failure) => {
                self.problem(None, strings::NOT_OPENED, strings::failure(&failure));
            }
        }
    }

    /// Says in the footer of each show of this computer in Show Mode what elsewhere is a card:
    /// nothing comes up over a show.
    fn tell_shows(&mut self, said: &alarm::Shown) {
        let docs = self.client.docs().iter();
        let showing: Vec<DocKey> = docs
            .filter(|d| d.show_mode() && !d.is_remote())
            .map(|d| d.key)
            .collect();
        for key in showing {
            self.notice(key, format!("{} {}", said.headline, said.text));
        }
    }

    /// The alarm is seen even when the app is behind another, or minimised.
    fn call_attention(&self, ctx: &Context) {
        for window in 0..self.windows.len().max(1) {
            let id = self.viewport(window);
            ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(
                id,
                ViewportCommand::RequestUserAttention(UserAttentionType::Critical),
            );
        }
    }

    /// The system's window that shows this workspace.
    pub(super) fn viewport_of(&self, key: DocKey) -> ViewportId {
        let at = self.windows.iter().position(|w| w.key == key);
        at.map_or(ViewportId::ROOT, |at| self.viewport(at))
    }

    /// The system's window that shows the workspace at this place.
    fn viewport(&self, at: usize) -> ViewportId {
        match self.windows.get(at) {
            Some(window) if self.first != First::Show(Some(window.key)) => {
                ViewportId::from_hash_of(("workspace", window.key.0))
            }
            _ => ViewportId::ROOT,
        }
    }

    fn focus(&self, ctx: &Context, key: DocKey) {
        if let Some(at) = self.windows.iter().position(|w| w.key == key) {
            ctx.send_viewport_cmd_to(self.viewport(at), ViewportCommand::Focus);
        }
    }

    /// Shows a file dialog; false when another is up already, as only one can be.
    fn pick(&mut self, wanted: Wanted, purpose: Purpose) -> bool {
        if self.dialog.is_some() {
            return false;
        }
        let dialog = (self.picker)(wanted, self.wake.clone());
        self.dialog = Some((dialog, purpose));
        true
    }

    /// The launcher: the first window with no workspace open, or a window of its own beside the
    /// workspaces (`beside`).
    /// Looks at the listed recent workspaces' files off this thread when the launcher shows or
    /// its list changes, takes in the answers, and gives the rows to list: those whose file is
    /// gone are left out, and come back once it is there again (AppController+Lifecycle.swift:
    /// 425-444), and which are not reachable.
    fn check_recents(&mut self, ctx: &Context) -> Vec<(usize, String, bool)> {
        let shown: Vec<String> = self
            .prefs
            .recent()
            .iter()
            .take(launcher::MOST)
            .cloned()
            .collect();
        let now = ctx.input(|i| i.time);
        if self.launcher_checked.as_ref() != Some(&shown) {
            self.recent_check.refresh(&shown, now);
            self.launcher_checked = Some(shown.clone());
        }
        if let Some(left) = self.recent_check.poll(now) {
            ctx.request_repaint_after(Duration::try_from_secs_f64(left).unwrap_or_default());
        }
        let listed: Vec<(usize, String, bool)> = shown
            .into_iter()
            .enumerate()
            .filter_map(|(at, path)| match self.recent_check.state(&path) {
                Reach::Missing => None,
                reach => Some((at, path, reach == Reach::Unreachable)),
            })
            .collect();
        let now: Vec<(String, bool)> = listed.iter().map(|(_, p, u)| (p.clone(), *u)).collect();
        if now != self.launcher_listed {
            self.launcher_notice = None;
            self.launcher_listed = now;
        }
        listed
    }

    /// What showing a cue's file in the file browser does (a test notes it and opens nothing).
    pub fn set_reveal_file(&mut self, reveal: Box<dyn FnMut(String)>) {
        self.reveal_file = reveal;
    }

    /// [`Self::set_reveal_file`], for opening one in its own app.
    pub fn set_open_file(&mut self, open: Box<dyn FnMut(String)>) {
        self.open_file = open;
    }

    /// How the launcher looks at a recent workspace's file (a disk that does not answer, in a
    /// test).
    pub fn set_recent_exists(&mut self, exists: crate::recent_check::Exists) {
        self.recent_check = RecentCheck::with(exists, Arc::clone(&self.wake));
        self.launcher_checked = None;
    }

    /// What the launcher last learned of a recent workspace's file.
    pub fn recent_reach(&self, path: &str) -> Reach {
        self.recent_check.state(path)
    }

    /// Whether the launcher is still looking at a recent workspace's file.
    pub fn recent_looking(&self, path: &str) -> bool {
        self.recent_check.looking(path)
    }

    fn launcher(&mut self, ui: &mut egui::Ui, beside: bool) {
        self.note_modifiers(ui.ctx());
        let presses = keys::take(
            ui.ctx(),
            None,
            Place {
                typing: ui.ctx().text_edit_focused(),
                list: false,
                clipboard: false,
                question: !self.questions.is_empty(),
                sheet: self.question().is_some_and(Question::takes_keys),
                recording: false,
                page_takes_new: false,
            },
        );
        let look = Look::from(ui);
        if !beside
            && let Some(alarm) = self.alarm.as_ref().or(self.remote_ended.as_ref())
            && alarm::draw(ui, alarm)
        {
            self.dismiss_alarm();
        }
        let ready = self.client.is_connected();
        let busy = self.opening > 0;
        let connect = ready && !self.connect_blocked();
        let listed = self.check_recents(ui.ctx());
        let recent: Vec<launcher::Recent<'_>> = listed
            .iter()
            .map(|(at, path, unreachable)| launcher::Recent {
                at: *at,
                path,
                unreachable: *unreachable,
            })
            .collect();
        let said = self.launcher_notice.as_ref().and_then(|path| {
            let at = self.prefs.recent().iter().position(|p| p == path)?;
            Some((
                strings::launcher_unreachable_notice(launcher::shown_name(path)),
                at,
            ))
        });
        let notice = said
            .as_ref()
            .map(|(text, at)| launcher::Notice { text, forget: *at });
        // A question over the list has its Return and arrows.
        // An open menu, a template tile's too, has them all.
        let keys = (beside || self.questions.is_empty()) && !controls::menu_open(ui.ctx());
        let templates = self.template_items();
        let lists = launcher::Lists {
            recent: &recent,
            notice,
            templates: &templates,
            known: self.templates.listing.known,
            covered: self.templates.takes_return(),
        };
        self.launcher_update = self.update_seen(&self.launcher_update);
        if self.launcher_update.version.is_some() {
            let seen = &mut self.launcher_update;
            let choice = Panel::bottom("newer version")
                .frame(Frame::new())
                .exact_size(update_notice::HEIGHT)
                .show_separator_line(false)
                .show(ui, |ui| update_notice::strip(ui, &look, seen))
                .inner;
            if let Some(choice) = choice {
                self.update_chosen(None, choice);
            }
        }
        let mut selected = self.launcher_chosen.clone();
        let chosen = CentralPanel::default()
            .frame(Frame::new().fill(look.window))
            .show(ui, |ui| {
                launcher::show(ui, lists, (ready, connect), (busy, keys), &mut selected)
            })
            .inner;
        self.launcher_chosen = selected;
        if !beside {
            let room = ui.ctx().content_rect();
            let taken = self.template_windows(ui.ctx(), room, None);
            for press in taken.presses {
                if let Press::Act(action) = press {
                    self.act(ui.ctx(), None, action);
                }
            }
            self.ask(ui.ctx(), None);
            self.show_notes_notices(ui.ctx(), None);
            self.show_update_window(ui.ctx(), None);
        }
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
            let files = i.raw.dropped_files.iter();
            files.map(|f| f.path().to_owned()).collect()
        });
        for path in dropped {
            self.open(path, None);
        }
        for press in presses {
            if let Press::Act(action) = press {
                self.act(ui.ctx(), None, action);
            }
        }
        if let Some(action) = chosen {
            self.act(ui.ctx(), None, action);
        }
        if ui.input(|i| i.viewport().close_requested()) && !self.ended {
            if beside {
                self.launcher_open = false;
            } else {
                ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                self.act(ui.ctx(), None, Action::Quit);
            }
        }
    }

    /// The size a workspace window opens at: its own, or the default fitted to the monitor.
    fn size_for(&self, at: usize, monitor: Option<egui::Vec2>) -> (egui::Vec2, Option<egui::Pos2>) {
        let own = self.windows.get(at).and_then(|w| w.layout.size);
        match own {
            Some(size) => (egui::Vec2::from(size), None),
            None => window::fit(window::DEFAULT_SIZE, monitor)
                .map_or((window::DEFAULT_SIZE, None), |(size, corner)| {
                    (size, Some(corner))
                }),
        }
    }

    /// Decides what the first window shows, now that workspaces came and went. Another show never
    /// moves into it: that show's own window, its place, size and keys, would go.
    fn place_first_window(&mut self, ctx: &Context) {
        let before = self.first;
        self.first = match (before, self.windows.first().map(|w| w.key)) {
            (_, None) => First::Launcher,
            (First::Launcher | First::Show(None), key) => First::Show(key),
            (First::Show(Some(own)), _) if !self.windows.iter().any(|w| w.key == own) => {
                First::Hidden
            }
            _ => before,
        };
        if self.first == before {
            return;
        }
        let root = ViewportId::ROOT;
        let hidden = self.first == First::Hidden;
        ctx.data_mut(|d| d.insert_temp(first_hidden(), hidden));
        if hidden {
            ctx.send_viewport_cmd_to(root, ViewportCommand::Visible(false));
            return;
        }
        let launcher = self.first == First::Launcher;
        if launcher != (before == First::Launcher) {
            self.remake_first_window(ctx, launcher);
        }
        if before == First::Hidden {
            ctx.send_viewport_cmd_to(root, ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(root, ViewportCommand::Minimized(false));
        }
    }

    /// The system's news of the other windows comes only as the first one's drawing draws them.
    /// eframe skips that drawing while every window it knows of is minimised, and one opened or
    /// restored then would stay blank and take no keys: the drawing is asked for all the same.
    fn draw_while_minimised(&self, ctx: &Context) {
        let asleep = ctx.input_for(ViewportId::ROOT, |i| {
            let all = &i.raw.viewports;
            (all.len() > 1 || self.windows.len() > 1)
                && all.values().all(|v| v.minimized == Some(true))
        });
        if asleep {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::RequestPaintWhileHidden);
        }
    }

    /// The first window is the launcher's, at the macOS launcher's size, while no workspace is
    /// open, and a workspace's otherwise.
    fn remake_first_window(&mut self, ctx: &Context, launcher: bool) {
        let root = ViewportId::ROOT;
        let monitor = ctx.input_for(root, |i| i.viewport().monitor_size);
        ctx.send_viewport_cmd_to(root, ViewportCommand::Fullscreen(false));
        ctx.send_viewport_cmd_to(root, ViewportCommand::Maximized(false));
        if launcher {
            ctx.send_viewport_cmd_to(root, ViewportCommand::MinInnerSize(window::LAUNCHER_LEAST));
            ctx.send_viewport_cmd_to(root, ViewportCommand::InnerSize(window::LAUNCHER_SIZE));
            if let Some(m) = monitor.filter(|m| m.is_finite() && m.x > 1.0 && m.y > 1.0) {
                let corner = ((m - window::LAUNCHER_SIZE) * 0.5).max(egui::Vec2::ZERO);
                ctx.send_viewport_cmd_to(root, ViewportCommand::OuterPosition(corner.to_pos2()));
            }
        } else {
            let (size, corner) = self.size_for(0, monitor);
            ctx.send_viewport_cmd_to(root, ViewportCommand::MinInnerSize(MIN_SIZE));
            ctx.send_viewport_cmd_to(root, ViewportCommand::InnerSize(size));
            if let Some(corner) = corner {
                ctx.send_viewport_cmd_to(root, ViewportCommand::OuterPosition(corner));
            }
        }
    }

    /// The question over a window, by its place among them all.
    fn question_over(&self, doc: Option<DocKey>) -> Option<usize> {
        let first = self.windows.first().map(|w| w.key);
        (self.questions.iter()).position(|(d, _)| *d == doc || (d.is_none() && doc == first))
    }

    /// Draws the question over a window and carries out its answer.
    fn ask(&mut self, ctx: &Context, doc: Option<DocKey>) {
        let at = self.question_over(doc);
        let Some((_, question)) = at.and_then(|i| self.questions.get_mut(i)) else {
            return;
        };
        if let Some(reply) = questions::show(ctx, question)
            && let Some((doc, question)) = at.and_then(|i| self.questions.remove(i))
        {
            self.reply(ctx, doc, question, reply);
        }
    }

    /// One workspace's window, in its own viewport.
    fn workspace(&mut self, ui: &mut egui::Ui, at: usize) {
        let ctx = ui.ctx().clone();
        let Some(key) = self.windows.get(at).map(|w| w.key) else {
            return;
        };
        // The frame's own time: what is shown for a while is timed by the frames that show it.
        let now = ctx.input(|i| i.time);
        let typing = ctx.text_edit_focused();
        let doing = self.doing(at);
        let question = doing.question;
        let app_busy = self.is_operator_busy(&ctx);
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        self.held.window(focused);
        self.note_modifiers(&ctx);

        let mut out = Vec::new();
        let (presses, main_front, tell) = {
            let (Some(doc), Some(window)) = (self.client.doc(key), self.windows.get_mut(at)) else {
                return;
            };
            window.note_refusals(&ctx, doc);
            // A drag or an open menu works on the selected cues, as typing does. A drag still does in
            // the frame of its release: a list scrolled then would take the drop to another row.
            // (A plain click does not: held there, the click would take the standby back from a GO just given.)
            let recording = doing.recording || doing.capture;
            let dragging = window.drag.is_some() || window.new_drag.is_some();
            let held = typing
                || recording
                || ctx.input(|i| i.pointer.any_down() || (dragging && i.pointer.any_released()))
                || egui::Popup::is_any_open(&ctx);
            window.app_busy = held || app_busy;
            if window.sync(doc, held, now) {
                out.push(Do::Choose);
            }
            let tell = window.selection_to_tell(doc);
            let front = tool_window::Front::Main {
                typing,
                list: !window.inspector.has_keys(&ctx),
            };
            let (place, _) = front.place(doing).unwrap_or_default();
            // Drawn inside this window, the settings' Import sheet has the keys it would have in its own.
            let sheet = ctx.embed_viewports() && window.settings.import.is_some();
            let place = Place {
                sheet: place.sheet || sheet,
                page_takes_new: ctx.embed_viewports()
                    && window.settings_open
                    && window.settings_page.takes_new(),
                ..place
            };
            // Windows drawn inside this one share its input: a list window clicked last has the keys.
            let presses = if ctx.embed_viewports() && window.keys_in.is_some() {
                Vec::new()
            } else if window.settings.canvas_has_keys(&ctx) {
                // A stage's canvas drawn inside this window has its arrows and letters.
                let own = settings::take_canvas_keys(&ctx);
                let presses = keys::take(&ctx, Some(doc), place);
                ctx.input_mut(|i| i.events.extend(own));
                presses
            } else {
                keys::take(&ctx, Some(doc), place)
            };
            (presses, focused.then_some(front), tell)
        };
        if let Some(cues) = tell {
            let call = self.client.request(key, Request::SetSelection { cues });
            if let Some(window) = self.windows.get_mut(at) {
                window.telling = Some(call);
            }
        }
        self.go_with_pick(key);
        self.carry_out(&ctx, key, out);
        if focused && !ctx.embed_viewports() {
            self.follow_window(&ctx, key, None);
        }
        // A key pressed here is the operator's in this window, wherever the pointer rests.
        if !presses.is_empty() {
            self.come_to(key, None, false);
        }
        for press in presses {
            self.press(&ctx, key, press);
        }

        let mut out = Vec::new();
        let first = self.windows.first().map(|w| w.key);
        let hosts_preferences = (self.preferences)
            .host(|k| self.windows.iter().any(|w| w.key == k), first)
            == Some(key);
        let mut tool_has_keys = false;
        let showing = self.connect_blocked();
        let mut in_view = None;
        // Asked before the windows below were drawn: their fields end their typing in this pass.
        let ends_typing = self
            .after_typing
            .as_ref()
            .is_some_and(|a| a.waiting.contains(&key));
        // The Timecode Status window lists every workspace's lists: drawn with the first window.
        let timecode_rows =
            (first == Some(key) && self.timecode_status.live()).then(|| self.timecode_rows());
        // The window with the keys, and what its workspace is doing now: a key pressed in the
        // status window does what it would do pressed there.
        let keys_to = if first == Some(key) {
            let client = &self.client;
            (self.fronts)
                .now(|k| client.doc(k).is_some(), first)
                .map(|(k, front)| {
                    let at = self.windows.iter().position(|w| w.key == k);
                    (k, front, at.map(|at| self.doing(at)).unwrap_or_default())
                })
        } else {
            None
        };
        // Import's menu names them as it opens.
        let others = self
            .windows
            .get(at)
            .is_some_and(|w| w.settings_open)
            .then(|| {
                let others = self.client.docs().iter();
                others
                    .filter(|d| d.key != key && !d.is_remote())
                    .map(|d| (d.key, d.name().to_owned()))
                    .collect()
            });
        // Every workspace's status window floats over this one too.
        let statuses: Vec<egui::Rect> = (self.windows.iter())
            .filter_map(|w| w.status.float_rect.filter(|_| w.warnings_open))
            .collect();
        let update = (self.windows.get(at)).map(|w| self.update_seen(&w.update));
        if let (Some(doc), Some(window)) = (self.client.doc(key), self.windows.get_mut(at)) {
            window.update = update.unwrap_or_default();
            window.settings.others = others.unwrap_or_default();
            window.asking = question;
            controls::set_asking(&ctx, question);
            window.tool_has_keys = false;
            window.front = None;
            let mut view = View {
                doc,
                win: window,
                out: &mut out,
                look: Look::from(ui),
                bound: self.client.is_bound(key),
                recent: self.prefs.recent(),
                copied: self.copied.as_deref(),
                connect: !showing,
                desktops: (self.desktop.can_black_out(), self.desktop.can_restore()),
                answered: !self.client.edits_out(key, self.client.last_asked(), true),
                now,
            };
            let status = (self.timecode_status.float_rect).filter(|_| self.timecode_status.open);
            view.win.float = self
                .templates
                .floats
                .iter()
                .copied()
                .chain(status)
                .chain(statuses.iter().copied())
                .collect();
            let alarm = self.alarm.as_ref().or(self.remote_ended.as_ref());
            window::show(ui, &mut view, alarm);
            // The card is over every window; the one in front tells of it, once.
            if alarm.is_none() {
                self.alarm_told = None;
            }
            let news = match alarm {
                None => spoken::Alarm::None,
                Some(a)
                    if focused && self.alarm_told.as_ref() != Some(a) && spoken::listens(ui) =>
                {
                    self.alarm_told = Some(a.clone());
                    spoken::Alarm::New(format!("{}. {}", a.headline, a.text))
                }
                Some(_) => spoken::Alarm::Told,
            };
            spoken::notices(ui, &doc.store, &mut view.win.spoken, view.bound, news);
            if hosts_preferences {
                self.preferences.own = preferences::Own {
                    launch: self.prefs.launch(),
                    tell_updates: self.prefs.tell_updates(),
                    ask_open_cue: self.prefs.ask_open_cue(),
                    hold_keys: self.prefs.hold_keys(),
                };
                preferences::window(&ctx, &mut view, &mut self.preferences);
            }
            if let Some(rows) = &timecode_rows {
                let keys_for = keys_to.and_then(|(k, front, doing)| {
                    self.client.doc(k).map(|doc| (doc, front, doing))
                });
                timecode_status::window(&ctx, &mut view, &mut self.timecode_status, rows, keys_for);
            }
            if let Some(files) = take_dropped(&ctx, &mut view.win.dropped, view.look) {
                view.out.push(match view.win.files_over {
                    Some(id) => Do::FilesIn(id, files),
                    None => Do::Files(files),
                });
            }
            let title = window::title(doc, view.win);
            if ctx.input(|i| i.viewport().title.as_deref() != Some(title.as_str())) {
                ctx.send_viewport_cmd(ViewportCommand::Title(title));
            }
            tool_has_keys = view.win.tool_has_keys;
            // The windows drawn inside this one have its keys while they were clicked last.
            in_view = if ctx.embed_viewports() {
                focused.then_some(view.win.keys_in)
            } else {
                match view.win.front.or(main_front) {
                    Some(tool_window::Front::Main { .. }) => Some(None),
                    Some(tool_window::Front::List { id, .. }) => Some(Some(id)),
                    _ => None,
                }
            };
            if let Some(front) = view.win.front.or(main_front) {
                self.fronts.note(key, front);
            }
        }
        if let Some(view) = in_view {
            self.follow_window(&ctx, key, view);
        }
        self.go_with_pick(key);
        // A list window or the inspector's in front has this workspace's keys: a hotkey held
        // there is let go when its key comes up there.
        self.held.window(tool_has_keys);
        // The keys pressed in the Timecode Status window or its monitor (drawn with the first
        // window) act in the window last in front, as on the Mac, where neither becomes key.
        if timecode_rows.is_some() {
            let presses = std::mem::take(&mut self.timecode_status.keys);
            self.held.window(self.timecode_status.has_keys);
            if let Some((to, front, _)) = keys_to {
                self.press_in_front(&ctx, to, front, presses);
            }
        }
        if first == Some(key) {
            let room = self
                .windows
                .get(at)
                .map_or(egui::Rect::NOTHING, |w| w.below_go);
            let taken = self.template_windows(&ctx, room, keys_to);
            self.held.window(taken.has_keys);
            if let Some((to, front, _)) = keys_to {
                self.press_in_front(&ctx, to, front, taken.presses);
            }
        }
        if hosts_preferences {
            let own = self.preferences.own;
            self.prefs.set_launch(own.launch);
            self.prefs.set_tell_updates(own.tell_updates);
            self.prefs.set_ask_open_cue(own.ask_open_cue);
            self.prefs.set_hold_keys(own.hold_keys);
        }
        self.carry_out(&ctx, key, out);
        if let Some(doc) = self.client.doc_mut(key) {
            doc.store.heads_drawn(ctx.input(|i| i.time));
        }
        if ends_typing {
            self.typed_drawn(&ctx, key);
        }
        self.ask(&ctx, Some(key));
        self.show_notes_notices(&ctx, Some(key));
        self.show_update_window(&ctx, Some(key));

        if ctx.input(|i| i.viewport().close_requested()) && !self.ended {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            let last = self.windows.len() == 1;
            self.act(
                &ctx,
                Some(key),
                if last { Action::Quit } else { Action::Close },
            );
        }
    }

    /// Carries out keys pressed in a window that has none of its own, in the workspace `to`'s
    /// window that was last in front.
    fn press_in_front(
        &mut self,
        ctx: &Context,
        to: DocKey,
        front: tool_window::Front,
        presses: Vec<Press>,
    ) {
        // A list window's keys act in it, while it is still open.
        let list = match front {
            tool_window::Front::List { id, .. } => Some(id).filter(|id| {
                (self.windows.iter())
                    .any(|w| w.key == to && w.list_windows.iter().any(|l| l.id == *id))
            }),
            _ => None,
        };
        for press in presses {
            match list {
                Some(id) => self.in_list_window(ctx, to, id, |app, ctx, key| {
                    app.press(ctx, key, press);
                }),
                None => self.press(ctx, to, press),
            }
        }
    }

    /// The operator's keys are in `view` of the workspace. Come to the workspace window with the pointer
    /// on its GO button, they may be about to press it, and the system can say so a frame later: until
    /// they do, press a key or point elsewhere, GO stays where its area says.
    fn follow_window(&mut self, ctx: &Context, key: DocKey, view: Option<u64>) {
        let on_go = view.is_none() && self.on_go(ctx, key);
        if !on_go || ctx.input(|i| i.pointer.primary_pressed() || i.pointer.primary_down()) {
            self.come_to(key, view, on_go);
        }
    }

    /// Whether the pointer is on the workspace window's GO button.
    fn on_go(&self, ctx: &Context, key: DocKey) -> bool {
        let button = self.windows.iter().find(|w| w.key == key);
        let at = ctx.input(|i| i.pointer.latest_pos());
        button
            .zip(at)
            .is_some_and(|(w, at)| w.go_button.contains(at))
    }

    /// What the workspace at `at` is doing now that its windows' keys depend on.
    fn doing(&self, at: usize) -> tool_window::Doing {
        let Some(window) = self.windows.get(at) else {
            return tool_window::Doing::default();
        };
        let key = window.key;
        tool_window::Doing {
            question: (self.questions.iter())
                .any(|(d, _)| *d == Some(key) || (d.is_none() && at == 0)),
            sheet: (self.questions.front()).is_some_and(|(d, q)| *d == Some(key) && q.takes_keys()),
            recording: window.inspector.recording.is_some(),
            capture: window.settings.capture.is_some(),
        }
    }

    /// Whether the operator types, has a menu open, holds the button or sets a key, in any window.
    fn is_operator_busy(&self, ctx: &Context) -> bool {
        typing::is_busy(ctx)
            || (self.windows.iter())
                .any(|w| w.inspector.recording.is_some() || w.settings.capture.is_some())
    }

    /// Every open workspace's timecode rows, in window order.
    fn timecode_rows(&self) -> timecode_status::Rows {
        let mut rows = timecode_status::Rows::default();
        for window in &self.windows {
            let Some(doc) = self.client.doc(window.key) else {
                continue;
            };
            let name = doc.name();
            rows.incoming.extend(
                crate::timecode::incoming(&doc.store, name)
                    .into_iter()
                    .map(|r| (doc.key, r)),
            );
            rows.outgoing.extend(
                crate::timecode::outgoing(&doc.store, name)
                    .into_iter()
                    .map(|r| (doc.key, r)),
            );
        }
        rows
    }

    /// Keeps the keys held in the window being drawn, when it is in front: each window has its own
    /// input, and an open asked for from any of them reads the keys held there.
    fn note_modifiers(&mut self, ctx: &Context) {
        let (focused, modifiers) =
            ctx.input(|i| (i.viewport().focused.unwrap_or(true), i.modifiers));
        if focused {
            self.modifiers = modifiers;
        }
    }

    /// Lets go of every held key once no workspace window has the keys, so none hears its key-up.
    fn let_go(&mut self) {
        for hotkey in self.held.end_frame() {
            self.client
                .hotkey(&hotkey, openlab_core::protocol::HotkeyPhase::Up, None);
        }
    }

    /// The alarm shown is read; what waited under it shows next.
    fn dismiss_alarm(&mut self) {
        if self.alarm.take().is_none() {
            self.remote_ended = None;
        }
    }

    fn doc(&self, key: DocKey) -> Option<&Doc> {
        self.client.doc(key)
    }
}

/// Whether the first window is hidden, for the threads that wake the app.
fn first_hidden() -> egui::Id {
    egui::Id::unique("the first window is hidden")
}

/// Asks for a frame, from any thread. eframe holds the first window's frames back to ten a second
/// while it is hidden or minimised, and it draws all the others: one of those that shows is then
/// asked for its own, which comes at once. The first is asked as well, as that one may be going.
pub fn wake(ctx: &Context) {
    let hidden = ctx.data(|d| d.get_temp(first_hidden()).unwrap_or(false));
    let other = ctx.input_for(ViewportId::ROOT, |i| {
        let all = &i.raw.viewports;
        let shown = |v: &egui::ViewportInfo| v.minimized != Some(true);
        if !hidden && all.get(&ViewportId::ROOT).is_none_or(shown) {
            return None;
        }
        (all.iter())
            .find(|(id, v)| **id != ViewportId::ROOT && shown(v))
            .map(|(id, _)| *id)
    });
    ctx.request_repaint_of(ViewportId::ROOT);
    if let Some(other) = other {
        ctx.request_repaint_of(other);
    }
}

/// Files the system dropped on the window: they come one by one, and are given once no more do.
fn take_dropped(ctx: &Context, dropped: &mut Vec<PathBuf>, look: Look) -> Option<Vec<PathBuf>> {
    let new: Vec<PathBuf> = ctx.input(|i| {
        let files = i.raw.dropped_files.iter();
        files.map(|f| f.path().to_owned()).collect()
    });
    if !new.is_empty() {
        dropped.extend(new);
        ctx.request_repaint();
    } else if !dropped.is_empty() {
        return Some(std::mem::take(dropped));
    } else if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("files over the window"),
        ));
        painter.rect_stroke(
            ctx.content_rect().shrink(2.0),
            4.0,
            egui::Stroke::new(3.0, look.blue),
            egui::StrokeKind::Inside,
        );
    }
    None
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.note_modifiers(ctx);
        self.fit_first_window(ctx);
        self.take_in(ctx);
        self.draw_while_minimised(ctx);
        // Hidden, it is closed only by the system or another program, as every window at once.
        let closing = ctx.input_for(ViewportId::ROOT, |i| i.viewport().close_requested());
        if closing && self.first == First::Hidden && !self.ended {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::CancelClose);
            let key = self.windows.first().map(|w| w.key);
            self.act(ctx, key, Action::Quit);
        }
        if self.ended {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.held.begin_frame();
        let launcher = self.windows.is_empty();
        self.launcher_templates(launcher || self.launcher_open);
        if !launcher && !self.launcher_open {
            self.launcher_checked = None;
            // A workspace window in front takes away what the launcher said.
            self.launcher_notice = None;
        }
        if launcher {
            self.launcher_open = false;
            let title = strings::APP_NAME.to_owned();
            if ui.input(|i| i.viewport().title.as_ref() != Some(&title)) {
                ui.ctx().send_viewport_cmd(ViewportCommand::Title(title));
            }
            self.launcher(ui, false);
            let ctx = ui.ctx().clone();
            self.connect_window(&ctx);
            self.let_go();
            self.tell_stages();
            window_icon::keep();
            return;
        }
        for at in 0..self.windows.len() {
            if at >= self.windows.len() {
                break;
            }
            if self.viewport(at) == ViewportId::ROOT {
                self.workspace(ui, at);
                continue;
            }
            // A window of its own size keeps it; a new one fits on the first one's monitor.
            let monitor = ui
                .ctx()
                .input_for(ViewportId::ROOT, |i| i.viewport().monitor_size);
            let size = self.size_for(at, monitor).0;
            let mut builder = window_icon::builder()
                .with_inner_size(size)
                .with_min_inner_size(MIN_SIZE);
            if self.windows.get(at).is_some_and(|w| w.behind) {
                builder = builder.with_active(false);
            }
            let ctx = ui.ctx().clone();
            ctx.show_viewport_immediate(self.viewport(at), builder, |ui, _| self.workspace(ui, at));
        }
        if self.launcher_open {
            let builder = window_icon::builder()
                .with_title(strings::APP_NAME)
                .with_inner_size(window::LAUNCHER_SIZE)
                .with_min_inner_size(window::LAUNCHER_LEAST);
            let ctx = ui.ctx().clone();
            ctx.show_viewport_immediate(ViewportId::from_hash_of("launcher"), builder, |ui, _| {
                self.launcher(ui, true);
            });
        }
        let ctx = ui.ctx().clone();
        self.connect_window(&ctx);
        self.let_go();
        self.tell_stages();
        self.hold_show();
        window_icon::keep();
    }

    fn on_exit(&mut self) {
        self.keep_notes_at_exit();
        // The system is ending the app, or it has ended itself: `end` twice is once.
        self.client.end(self.ended);
    }
}
