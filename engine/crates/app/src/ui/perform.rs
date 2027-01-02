// SPDX-License-Identifier: GPL-3.0-or-later

//! Carries out what the operator asked for.

use eframe::egui::{Context, Event, ViewportCommand, ViewportId};
use openlab_core::protocol::{ErrorBody, ErrorCode, HotkeyPhase, Request, TransportAction};
use openlab_core::{Command, ContinueMode, CueId, CueListId, CueProperty, Position, Target};

use super::actions::{self, Action};
use super::files::Wanted;
use super::format::Ask;
use super::inspector::{self, basics::cue_file};
use super::keys::Press;
use super::leave::REMOTE_ANSWER_WAIT;
use super::questions::{Kind, Question, Reply};
use super::theme::Look;
use super::window::{Do, PasteFor, SidebarTab, View};
use super::{AfterAnswers, AfterTyping, App, Purpose, sent, transport};
use crate::client::{Doc, DocKey, Failure};
use crate::recent_check::Reach;
use crate::store::Leaves;
use crate::{cues, paste, strings};

/// What the window commands of the Window and View menus do to the system's window.
fn window_command(ctx: &Context, id: ViewportId, action: Action) {
    let (maximized, fullscreen) = ctx.input_for(id, |i| {
        let v = i.viewport();
        (v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false))
    });
    let command = match action {
        Action::Minimize => ViewportCommand::Minimized(true),
        Action::Zoom => ViewportCommand::Maximized(!maximized),
        _ => ViewportCommand::Fullscreen(!fullscreen),
    };
    ctx.send_viewport_cmd_to(id, command);
}

/// The actions that close workspaces, which end what is typed in the settings too.
fn leaves(action: Action) -> bool {
    matches!(action, Action::Close | Action::CloseAll | Action::Quit)
}

/// How long the clipboard's text may take after it was asked for: a frame, or for a list window,
/// whose own drawing passes the request on, two, however long another program holds the clipboard;
/// and this many seconds, however many frames are drawn.
const PASTE_FRAMES: u64 = 2;
const PASTE_WAIT: f64 = 3.0;

impl App {
    pub(super) fn carry_out(&mut self, ctx: &Context, key: DocKey, all: Vec<Do>) {
        let mut refused = false;
        for one in all {
            match one {
                Do::Act(action) => self.act(ctx, Some(key), action),
                Do::CopyList(list) => {
                    self.copy_list(ctx, key, list);
                }
                Do::PasteIntoList(list) => self.ask_paste(ctx, key, Some(PasteFor::List(list))),
                Do::ActIn(id, action) => self.in_list_window(ctx, key, id, |app, ctx, key| {
                    app.act(ctx, Some(key), action);
                }),
                Do::PressIn(id, press) => self.in_list_window(ctx, key, id, |app, ctx, key| {
                    app.press(ctx, key, press);
                }),
                Do::Press(press) => self.press(ctx, key, press),
                Do::Edit(command, coalesce) => {
                    self.forget_refusals(key, refused);
                    self.edit(key, command, coalesce);
                }
                Do::Notes(command, cue, text, visit) => {
                    self.forget_refusals(key, refused);
                    let command = self.as_sent(key, command);
                    let call = self.client.edit_joined(key, command.clone(), visit);
                    self.hold(key, Some(command), call.clone());
                    self.then(call, move |app, answer| {
                        if let Err(why) = answer {
                            app.notes_refused(key, cue, text, &why);
                        }
                    });
                }
                Do::NotesLost(text) => {
                    self.notes_lost(Some(key), strings::NOTES_CUE_GONE.to_owned(), text);
                }
                Do::Relink(command, owners) => self.relink_found(key, command, owners),
                Do::CartGrid(list, grid) => {
                    let call = self
                        .client
                        .edit_call(key, Command::SetCartGrid { id: list, grid });
                    if let Some(window) = self.window_mut(key) {
                        window.grid_asked = Some((call, list, grid));
                    }
                }
                Do::Settings(command) => {
                    self.forget_refusals(key, refused);
                    let whole = sent::whole(&command);
                    let held = sent::held(&command).then(|| command.clone());
                    if !whole && self.window_mut(key).is_some_and(|w| w.settings_open) {
                        // The settings window covers the footer: it says a refusal itself.
                        let call = self.client.settings_call(key, command, None);
                        self.hold(key, held, call.clone());
                        self.then(call, move |app, answer| {
                            if let (Err(why), Some(window)) = (answer, app.window_mut(key)) {
                                window.settings.say(crate::strings::failure(&why));
                            }
                        });
                        continue;
                    }
                    let call = self.client.edit_settings(key, command, None);
                    self.hold(key, held, call);
                }
                Do::SettingsThen(command, coalesce, then) => {
                    self.forget_refusals(key, refused);
                    let call = self.client.settings_call(key, command, coalesce);
                    self.then(call, move |app, answer| then(app, key, answer));
                }
                Do::Transport(actions) => self.client.transport_all(key, actions),
                Do::Choose => self.choose(key),
                Do::ChooseIn(id) => {
                    let open = |w: &mut super::Window| w.list_windows.iter().any(|l| l.id == id);
                    if self.window_mut(key).is_some_and(open) {
                        self.in_list_window(ctx, key, id, |app, _, key| app.choose(key));
                    }
                }
                Do::Tell(request) => self.client.tell(key, request),
                Do::Ask(request, then) => {
                    let call = self.client.request(key, request);
                    self.then(call, move |app, answer| then(app, key, answer));
                }
                Do::AskApp(request, then) => {
                    let call = self.client.app_request(request);
                    self.then(call, move |app, answer| then(app, key, answer));
                }
                Do::With(then) => then(self, key),
                Do::Say(text) => self.say(key, text),
                Do::Refuse(text) => {
                    refused = true;
                    if let Some(window) = self.window_mut(key) {
                        window.refusals += 1;
                    }
                    self.refuse(key, text);
                }
                Do::Reveal(cue) => self.reveal(key, cue),
                Do::ChooseCue(cue) => self.choose_cue(key, cue),
                Do::ShowTarget(target) => self.show_target(key, target),
                Do::ChooseFile(cue) => self.choose_file(key, cue),
                Do::RevealFile(file) => (self.reveal_file)(file),
                Do::OpenFile(file) => (self.open_file)(file),
                Do::ListShowFiles => self.list_show_files(key),
                Do::UseShowFile(file) => self.use_show_file(key, file),
                Do::Pick(wanted, then) => {
                    let then = Box::new(move |app: &mut App, path| then(app, key, path));
                    self.pick(wanted, Purpose::Then(then));
                }
                Do::Find(forward) => self.find_step(key, forward),
                Do::OscCapture(on) => {
                    if let Some(doc) = self.client.doc_mut(key) {
                        doc.store.osc_captured = None;
                    }
                    self.client.tell(key, Request::SetOscCapture { on });
                }
                Do::MidiCapture(on) => {
                    if let Some(doc) = self.client.doc_mut(key) {
                        doc.store.midi_captured = None;
                    }
                    self.client.tell(key, Request::SetMidiCapture { on });
                }
                Do::Files(files) => self.files(key, &files),
                Do::FilesIn(id, files) => self.in_list_window(ctx, key, id, |app, _, key| {
                    app.files(key, &files);
                }),
                Do::AddAtIn(id, kind, at, tile) => {
                    self.in_list_window(ctx, key, id, |app, _, key| {
                        if !app.locked(key) {
                            app.add_at(key, kind, at, tile);
                        }
                    });
                }
                Do::AddAt { kind, at, tile } => {
                    if !self.locked(key) {
                        self.add_at(key, kind, at, tile);
                    }
                }
                Do::CopyAtIn(id, cues, at) => {
                    self.in_list_window(ctx, key, id, |app, _, key| app.copy_at(key, &cues, at));
                }
                Do::CopyAt(cues, at) => self.copy_at(key, &cues, at),
                Do::Question(question) => self.questions.push_back((Some(key), question)),
                Do::DismissAlarm => self.dismiss_alarm(),
                Do::Update(choice) => self.update_chosen(Some(key), choice),
            }
        }
    }

    /// Sends an edit of the show. One that sends a whole value is held until it is answered, so
    /// the next edit of that value builds on it.
    pub(super) fn edit(&mut self, key: DocKey, command: Command, coalesce: Option<String>) {
        let held = sent::whole(&command).then(|| command.clone());
        let command = self.as_sent(key, command);
        let call = self.client.edit(key, command, coalesce);
        self.hold(key, held, call);
    }

    /// The command as the engine takes it: an edit of a list's stand-in cue is the list's.
    fn as_sent(&self, key: DocKey, command: Command) -> Command {
        match self.doc(key) {
            Some(doc) => crate::lists::rewrite(&doc.store, command),
            None => command,
        }
    }

    /// The operator has gone to `list`: GO goes there with them.
    pub(super) fn go_to(&mut self, key: DocKey, list: CueListId) {
        if let Some(doc) = self.client.doc_mut(key) {
            doc.store.go_to(list);
        }
    }

    /// The operator is in `view` (a list window's number, or the workspace window). Come from
    /// another of the workspace's windows they are on the list it shows; in the one they were in
    /// GO stays where the engine has put it since. A press on the GO button is no such coming: it
    /// fires what the GO area says it does.
    pub(super) fn come_to(&mut self, key: DocKey, view: Option<u64>, on_go: bool) {
        let list = self.with(key, |_, window| {
            let came = std::mem::replace(&mut window.go_view, view) != view;
            window.list_of_view(view).filter(|_| came && !on_go)
        });
        if let Some(list) = list {
            self.go_to(key, list);
        }
    }

    /// GO goes with a list picked in this frame.
    pub(super) fn go_with_pick(&mut self, key: DocKey) {
        if let Some(list) = self.window_mut(key).and_then(|w| w.go_to.take()) {
            self.go_to(key, list);
        }
    }

    fn hold(&mut self, key: DocKey, held: Option<Command>, call: crate::client::Call) {
        if let (Some(command), Some(window)) = (held, self.window_mut(key)) {
            window.sent.hold(command, call);
        }
    }

    /// An edit was sent: a refusal said before this frame (not `refused` in it) no longer applies.
    fn forget_refusals(&mut self, key: DocKey, refused: bool) {
        if let Some(window) = self.window_mut(key) {
            window.settings.edited();
            if !refused {
                window.inspector.refusal = None;
            }
        }
    }

    fn refuse(&mut self, key: DocKey, text: String) {
        let show_mode = self.doc(key).is_some_and(Doc::show_mode);
        match self.window_mut(key) {
            Some(w) if w.inspector.popped || w.layout.inspector && !show_mode => {
                crate::applog::log(&text);
                w.inspector.refusal = Some(text);
            }
            _ => self.say(key, text),
        }
    }

    pub(super) fn say(&mut self, key: DocKey, text: impl Into<String>) {
        if let Some(doc) = self.client.doc_mut(key) {
            doc.notice(text);
        }
    }

    /// Carries out something a list window asked for, on its own selection and list: they stand
    /// in for the workspace window's while it is done, so it is done by the same code.
    pub(super) fn in_list_window(
        &mut self,
        ctx: &Context,
        key: DocKey,
        id: u64,
        then: impl FnOnce(&mut Self, &Context, DocKey),
    ) {
        self.trade_list_window(key, id);
        let before = self.window_mut(key).and_then(|w| w.acting_in.replace(id));
        then(self, ctx, key);
        if let Some(window) = self.window_mut(key) {
            window.acting_in = before;
        }
        self.trade_list_window(key, id);
    }

    pub(super) fn trade_list_window(&mut self, key: DocKey, id: u64) {
        if let Some(window) = self.window_mut(key) {
            let mut all = std::mem::take(&mut window.list_windows);
            if let Some(lw) = all.iter_mut().find(|l| l.id == id) {
                lw.trade(window);
            }
            window.list_windows = all;
        }
    }

    /// The window the clipboard is asked of: the list window a command came from, where it is a
    /// window of its own, so the paste comes back there and lands on its selection.
    fn paste_viewport(&self, ctx: &Context, key: DocKey) -> ViewportId {
        let list = self
            .windows
            .iter()
            .find(|w| w.key == key)
            .and_then(|w| w.acting_in);
        match list {
            Some(id) if !ctx.embed_viewports() => super::list_window::viewport(key, id),
            _ => ctx.viewport_id(),
        }
    }

    /// Every show of this computer panics, and another computer's whose window it was asked in, if
    /// this one may; its window says why not.
    pub(super) fn panic(&mut self, key: Option<DocKey>) {
        // A row's line still held is let go of with nothing told: its release would come after
        // the panic.
        for window in &mut self.windows {
            window.scrub.end();
        }
        self.client.panic();
        if let Some(key) = key.filter(|k| self.doc(*k).is_some_and(Doc::is_remote)) {
            self.client.transport(key, TransportAction::PANIC);
        }
    }

    pub(super) fn press(&mut self, ctx: &Context, key: DocKey, press: Press) {
        match press {
            Press::Act(Action::Panic) => {
                let mut osc_capture = false;
                let mut midi_capture = false;
                if let Some(window) = self.window_mut(key) {
                    midi_capture = window.midi_wait.take().is_some();
                    window.editing = None;
                    window.drag = None;
                    window.drop_typed();
                    window.inspector.recording = None;
                    osc_capture = window.settings.osc_capture.take().is_some();
                }
                self.panic(Some(key));
                if osc_capture {
                    self.client.tell(key, Request::SetOscCapture { on: false });
                }
                if midi_capture {
                    self.client.tell(key, Request::SetMidiCapture { on: false });
                }
            }
            Press::Act(action) => self.act(ctx, Some(key), action),
            Press::GoKey(by) | Press::AuditionGoKey(by) => {
                let wait = self
                    .doc(key)
                    .is_some_and(|d| d.store.workspace().settings.go_needs_key_up);
                if self.held.go(by) || !wait {
                    let go = match press {
                        Press::AuditionGoKey(_) => Action::AuditionGo,
                        _ => Action::Go,
                    };
                    self.act(ctx, Some(key), go);
                }
            }
            // The engine fires it in every show open here, whichever window has the keys; a cue of
            // another computer's show is fired there.
            Press::HotkeyDown(_, hotkey)
                if self.doc(key).is_some_and(Doc::is_remote) && !self.fires_here(&hotkey) =>
            {
                self.refuse_remote(key, strings::collab::HOTKEY.to_owned(), None);
            }
            Press::HotkeyDown(by, hotkey) => {
                self.client.hotkey(&hotkey, HotkeyPhase::Down, Some(key));
                self.held.down(by, hotkey);
            }
            Press::KeyUp(by) => {
                for hotkey in self.held.up(by) {
                    self.client.hotkey(&hotkey, HotkeyPhase::Up, Some(key));
                }
            }
            Press::Arrow { down, extend } => self.arrow(ctx, key, down, extend),
            Press::Fold { open, inside } => self.fold(ctx, key, open, inside),
            Press::Paste(text) => {
                // An empty clipboard sends no text: what was asked of it is not of the next paste.
                let frame = ctx.cumulative_frame_nr_for(ViewportId::ROOT);
                let now = self.now();
                let asked = self.window_mut(key).and_then(|w| w.paste_for.take());
                let current = |(at, since, _): &(u64, f64, PasteFor)| {
                    frame <= at + PASTE_FRAMES || now - since < PASTE_WAIT
                };
                match asked.filter(current).map(|(.., what)| what) {
                    Some(PasteFor::Properties) => self.paste_properties(key, &text),
                    Some(PasteFor::Only(prop)) => self.paste_only(key, prop, &text),
                    Some(PasteFor::List(list)) => self.paste_into(key, list, &text),
                    Some(PasteFor::Field) => {}
                    None => self.paste(key, &text),
                }
            }
            Press::FieldPasted => {
                if let Some(window) = self.window_mut(key) {
                    window.paste_for = None;
                }
            }
            Press::PasteProperties(text) => {
                if let Some(window) = self.window_mut(key) {
                    window.paste_for = None;
                }
                self.paste_properties(key, &text);
            }
            Press::Record(hotkey) if self.capturing(key) => {
                let edit = self.with(key, |doc, window| {
                    let slot = window.settings.capture.take()?;
                    let edit = super::settings::record_key(&doc.store, slot, hotkey);
                    if let Err(why) = &edit {
                        window.settings.key_refusal = Some((slot, why.clone()));
                    }
                    Some((slot, edit.ok()?))
                });
                if let Some((slot, command)) = edit {
                    let call = self.client.settings_call(key, command, None);
                    let then = super::settings::key_answered(slot);
                    self.then(call, move |app, answer| then(app, key, answer));
                }
            }
            Press::Record(hotkey) => {
                let edit = self.with(key, |doc, window| {
                    let id = window.inspector.recording.take()?;
                    let cue = crate::lists::subject(&doc.store, id)?;
                    let cue = window.sent.cue(&[], &cue);
                    Some(inspector::triggers::record(&doc.store, &cue, hotkey))
                });
                match edit {
                    Some(Ok(command)) => self.edit(key, command, None),
                    Some(Err(why)) => self.say(key, why),
                    None => {}
                }
            }
        }
    }

    /// A cue, a cue list or a cart of a show open here has this hotkey.
    fn fires_here(&self, hotkey: &openlab_core::Hotkey) -> bool {
        let ours = self.client.docs().iter().filter(|d| !d.is_remote());
        ours.map(|d| d.store.workspace()).any(|w| {
            !w.cues_with_hotkey(hotkey).is_empty() || !w.lists_with_hotkey(hotkey).is_empty()
        })
    }

    /// A key for the key map is being waited for.
    fn capturing(&mut self, key: DocKey) -> bool {
        self.with(key, |_, window| Some(window.settings.capture.is_some()))
            .unwrap_or(false)
    }

    /// Reads a workspace and its window together.
    pub(super) fn with<T>(
        &mut self,
        key: DocKey,
        read: impl FnOnce(&crate::client::Doc, &mut super::Window) -> Option<T>,
    ) -> Option<T> {
        let doc = self.client.doc(key)?;
        let window = self.windows.iter_mut().find(|w| w.key == key)?;
        read(doc, window)
    }

    fn selected(&mut self, key: DocKey) -> Vec<CueId> {
        self.with(key, |doc, window| Some(window.selected(doc)))
            .unwrap_or_default()
    }

    /// The operator chose cues: a locked playhead goes to the one chosen last.
    fn choose(&mut self, key: DocKey) {
        let to = self.with(key, |doc, window| {
            let locked = doc.locks_playhead();
            let lead = window.selection.lead()?;
            // Compared with a move on its way and never with where the playhead shows: a choice,
            // another and the first again must end on the first, and somebody else's GO may not have
            // been heard of yet, so the cue shown standing by is asked for too. Where a GO on its way
            // leads is not known here.
            let on_its_way = doc.store.head_on_its_way(window.list);
            let there = on_its_way == Some(Leaves::Known(Some(lead)));
            locked.then_some((window.list, (!there).then_some(lead)))
        });
        self.leave_list(key);
        // The operator is on the list they choose in, the cue standing by already or not.
        if let Some((list, move_to)) = to {
            self.go_to(key, list);
            if let Some(doc) = self.client.doc_mut(key).filter(|_| move_to.is_none()) {
                doc.store.head_chosen(list);
            }
        }
        self.playhead(key, to.and_then(|(_, to)| to));
    }

    /// The operator chose a cue of the workspace window: its inspector shows cues again, not the list
    /// picked in the sidebar.
    fn leave_list(&mut self, key: DocKey) {
        if let Some(window) = self.window_mut(key).filter(|w| w.acting_in.is_none()) {
            window.leave_list();
        }
    }

    fn playhead(&mut self, key: DocKey, to: Option<CueId>) {
        let Some(cue) = to else { return };
        self.leave_list(key);
        // A cart has no playhead: choosing a tile moves none.
        let Some(list) = self.with(key, |doc, window| {
            doc.store
                .workspace()
                .has_playhead(window.list)
                .then_some(window.list)
        }) else {
            return;
        };
        self.go_to(key, list);
        let action = TransportAction::SetPlayhead {
            list,
            cue: Some(cue),
        };
        let call = self.client.transport(key, action);
        if let Some(window) = self.window_mut(key) {
            window.ask_playhead(list, cue, call);
        }
    }

    /// The cue the playhead of the list shown stands on for the operator: where they put it last,
    /// or saw it. `None`: something they pressed is on its way and beside other people nobody
    /// knows, which is said; a step from there is not done, nor a GO after it.
    fn known_head(&mut self, ctx: &eframe::egui::Context, key: DocKey) -> Option<Leaves> {
        let now = ctx.input(|i| i.time);
        let list = self.windows.iter().find(|w| w.key == key)?.list;
        let doc = self.client.doc_mut(key)?;
        let head = doc.store.step_from(list, now);
        if head == Leaves::Unknown && doc.others_here() {
            doc.store.lose_head(list);
            doc.not_known();
            return None;
        }
        Some(head)
    }

    /// Moves the playhead of the list shown a step.
    fn step(
        &mut self,
        ctx: &eframe::egui::Context,
        key: DocKey,
        to: impl FnOnce(&crate::store::Store, &super::Window, Option<CueId>) -> Option<CueId>,
    ) {
        let Some(head) = self.known_head(ctx, key) else {
            return;
        };
        let to = self.with(key, |doc, window| {
            let from = match head {
                Leaves::Known(from) => from,
                Leaves::Unknown => doc.store.playhead(window.list),
            };
            to(&doc.store, window, from)
        });
        self.playhead(key, to);
    }

    /// The cue a step of the selection goes from: the one chosen last or, where the selection and
    /// the playhead go together, the playhead's, which the selection may not have followed yet.
    /// `None`: as of [`Self::known_head`].
    fn lead(&mut self, ctx: &eframe::egui::Context, key: DocKey) -> Option<Option<CueId>> {
        let (lead, together) = self.with(key, |doc, window| {
            let lead = window.selection.lead();
            let on_its_way = doc.store.head_on_its_way(window.list).is_some();
            let same = on_its_way || lead == doc.store.playhead(window.list);
            Some((lead, doc.locks_playhead() && same))
        })?;
        if !together {
            return Some(lead);
        }
        match self.known_head(ctx, key)? {
            Leaves::Known(head) => Some(head),
            Leaves::Unknown => Some(lead),
        }
    }

    fn arrow(&mut self, ctx: &eframe::egui::Context, key: DocKey, down: bool, extend: bool) {
        let Some(lead) = self.lead(ctx, key) else {
            return;
        };
        self.with(key, |doc, window| {
            let count = window.rows.all().len();
            let now = lead
                .and_then(|cue| window.rows.shown(&doc.store, cue))
                .and_then(|cue| window.rows.index(cue));
            let to = match now {
                Some(at) if down => (at + 1).min(count.saturating_sub(1)),
                Some(at) => at.saturating_sub(1),
                None if down => 0,
                None => count.saturating_sub(1),
            };
            let cue = window.rows.all().get(to)?.cue;
            if extend {
                window.selection.extend_to(&window.rows, cue);
            } else {
                window.selection.set(cue);
            }
            window.scroll_to = Some(cue);
            Some(())
        });
        self.choose(key);
    }

    /// Left and Right on the selected rows, as AppKit's outline takes them: they close or open the
    /// groups among them, and Left on one row that is no open group goes to the group around it.
    fn fold(&mut self, ctx: &eframe::egui::Context, key: DocKey, open: bool, inside: bool) {
        // Out of a group is a step, too.
        let out = self.with(key, |_, window| {
            let mut rows = window.rows.all().iter();
            let open_group = rows.any(|r| r.is_group && r.open && window.selection.contains(r.cue));
            (!open && !open_group).then_some(())
        });
        if out.is_some() {
            let Some(lead) = self.lead(ctx, key) else {
                return;
            };
            if let (Some(lead), Some(window)) = (lead, self.window_mut(key))
                && window.selection.lead() != Some(lead)
            {
                window.selection.set(lead);
            }
        }
        let moved = self.with(key, |doc, window| {
            let store = &doc.store;
            // A cart draws no rows to open.
            if store.list(window.list)?.is_cart() {
                return None;
            }
            let groups: Vec<CueId> = window
                .rows
                .all()
                .iter()
                .filter(|r| r.is_group && window.selection.contains(r.cue))
                .filter(|r| r.open != open || (open && inside))
                .map(|r| r.cue)
                .collect();
            if groups.is_empty() && !open {
                let around = store.index().ancestors(window.selection.one()?).next()?;
                window.selection.set(around);
                window.scroll_to = Some(around);
                return Some(());
            }
            for group in &groups {
                window.rows.set_open(*group, open);
            }
            if inside {
                for id in store.index().list_order(window.list) {
                    if store.index().ancestors(id).any(|a| groups.contains(&a)) {
                        window.rows.set_open(id, open);
                    }
                }
            }
            window.rows.update(store, window.list);
            window.selection.keep_shown(&window.rows).then_some(())
        });
        if moved.is_some() {
            self.choose(key);
        }
    }

    fn reveal(&mut self, key: DocKey, cue: CueId) {
        self.with(key, |doc, window| {
            let list = doc.store.index().list_of(cue)?;
            window.show_list(list);
            window.keep_selection(doc);
            window.select(doc, &[cue]);
            Some(())
        });
    }

    fn choose_cue(&mut self, key: DocKey, cue: CueId) {
        self.reveal(key, cue);
        self.choose(key);
    }

    /// Goes to a cue's target: a cue is chosen, a cue list or cart shown as a click on its row in
    /// the sidebar shows it (no playhead moves). A list window has no inspector: only its list
    /// changes.
    fn show_target(&mut self, key: DocKey, target: CueId) {
        let list = match self.doc(key).and_then(|d| d.store.target(target)) {
            Some(Target::List(list)) => list.id,
            Some(Target::Cue(_)) => return self.choose_cue(key, target),
            None => return,
        };
        if let Some(window) = self.window_mut(key) {
            window.show_list(list);
            if window.acting_in.is_none() {
                window.inspect_list(list);
            }
        }
        self.go_to(key, list);
    }

    fn choose_file(&mut self, key: DocKey, cue: CueId) {
        let video = self
            .doc(key)
            .and_then(|d| d.store.cue(cue))
            .map(|c| c.kind.type_name() == "video");
        // The file has to be on that computer, where no dialog of this one looks.
        if self.doc(key).is_some_and(Doc::is_remote) {
            return self.choose_show_file(key, cue);
        }
        if let Some(video) = video
            && !self.locked(key)
        {
            self.pick(Wanted::Media { video }, Purpose::Media { doc: key, cue });
        }
    }

    /// Find's Next and Previous (`Some`) select a found cue as a click would, and Select Found
    /// (`None`) all of them; the playhead follows as it does a click.
    fn find_step(&mut self, key: DocKey, forward: Option<bool>) {
        if self.in_show_mode(key) {
            return;
        }
        let chosen = self.with(key, |doc, window| {
            let cues = doc.store.list(window.list)?.cues.as_slice();
            let matches = super::find::matches(&doc.store, cues, &window.find.query);
            let chosen = match forward {
                None => matches.clone(),
                Some(forward) => {
                    // A click elsewhere ends the walk: the next step starts from the selection.
                    let current = window
                        .find
                        .current
                        .filter(|c| window.selection.one() == Some(*c))
                        .and_then(|c| matches.iter().position(|m| *m == c));
                    let order = super::find::order(cues);
                    let at = super::find::step(
                        &matches,
                        current,
                        forward,
                        window.selection.lead(),
                        &order,
                    )?;
                    let cue = *matches.get(at)?;
                    window.find.current = Some(cue);
                    vec![cue]
                }
            };
            window.find.matches = matches;
            (!chosen.is_empty()).then(|| {
                window.select(doc, &chosen);
                chosen
            })
        });
        if chosen.is_some() {
            self.choose(key);
        }
    }

    /// Whether this workspace cannot be edited (Show Mode, or another computer's show that does not
    /// allow it); says why.
    pub(super) fn locked(&mut self, key: DocKey) -> bool {
        let code = self.doc(key).and_then(Doc::edit_refusal);
        self.refuses(key, code) || self.in_show_mode(key)
    }

    /// Whether Show Mode has put this away; says so.
    fn in_show_mode(&mut self, key: DocKey) -> bool {
        let Some(doc) = self.doc(key).filter(|d| d.show_mode()) else {
            return false;
        };
        if doc.is_remote() {
            return self.refuses(key, Some(ErrorCode::ShowModeViewOnly));
        }
        self.say(key, strings::failure(&Failure::ShowMode));
        true
    }

    /// Says why another computer's show does not allow something; true with a reason.
    fn refuses(&mut self, key: DocKey, code: Option<ErrorCode>) -> bool {
        let Some(code) = code else { return false };
        let failure = Failure::Engine(ErrorBody::new(code, String::new()));
        self.refuse_remote(key, strings::failure(&failure), Some(code));
        true
    }

    /// A file of this computer is of no use to another computer's show: says so.
    pub(super) fn refuses_dropped(&mut self, key: DocKey) -> bool {
        let remote = self.doc(key).is_some_and(Doc::is_remote);
        if remote {
            self.refuse_remote(key, strings::collab::DROPPED.to_owned(), None);
        }
        remote
    }

    /// A line in the footer of a workspace's window, or of the first with none.
    pub(super) fn say_to(&mut self, key: Option<DocKey>, text: &str) {
        let first = self.windows.first().map(|w| w.key);
        if let Some(key) = key.or(first) {
            self.say(key, text);
        }
    }

    fn paste(&mut self, key: DocKey, text: &str) {
        if self.locked(key) {
            return;
        }
        if self
            .doc(key)
            .is_some_and(|d| cues::is_foreign_files(&d.store, text))
        {
            self.say(key, strings::collab::PASTE_FILES);
            return;
        }
        let made = self.with(key, |doc, window| {
            let selected = window.selected(doc);
            cues::paste(&doc.store, window.list, &selected, text, window.chosen_tile)
        });
        match made {
            Some(paste) => self.send_paste(key, paste),
            None => self.say(key, strings::NOTHING_TO_PASTE),
        }
    }

    /// Sends a paste, whose cues are selected in the window once they are there.
    fn send_paste(&mut self, key: DocKey, (command, at, count): (Command, Position, usize)) {
        if cues::is_too_long(&command) {
            self.say(key, strings::TOO_MUCH_TO_COPY);
            return;
        }
        let call = self.client.edit_call(key, command);
        if let Some(window) = self.window_mut(key) {
            window.awaited.paste(call, at, count);
        }
    }

    /// Copies of dragged cues, where they were let go. The clipboard is left as it is.
    fn copy_at(&mut self, key: DocKey, dragged: &[CueId], at: Position) {
        if self.locked(key) {
            return;
        }
        let made = self.with(key, |doc, _| cues::copies(&doc.store, dragged, at));
        if let Some(paste) = made {
            self.send_paste(key, paste);
        }
    }

    /// Pastes at the end of a list, shown or not: nothing is selected by it, as on the Mac.
    fn paste_into(&mut self, key: DocKey, list: CueListId, text: &str) {
        if self.locked(key) {
            return;
        }
        let Some(doc) = self.doc(key) else {
            return;
        };
        if cues::is_foreign_files(&doc.store, text) {
            self.say(key, strings::collab::PASTE_FILES);
            return;
        }
        // The list may have gone while its cues were asked for.
        if doc.store.list(list).is_none() {
            return;
        }
        match cues::paste(&doc.store, list, &[], text, None) {
            Some((command, ..)) => self.edit(key, command, None),
            None => self.say(key, strings::NOTHING_TO_PASTE),
        }
    }

    /// Asks which properties of the copied cue go onto the selected cues.
    fn paste_properties(&mut self, key: DocKey, text: &str) {
        if self.locked(key) {
            return;
        }
        let asked = self.with(key, |doc, window| {
            let source = paste::source(text)?;
            let targets = window.selected(doc);
            let selected: Vec<_> = targets.iter().filter_map(|id| doc.store.cue(*id)).collect();
            let offered = paste::offered(&doc.store, &source, &selected);
            Some((source, targets, offered))
        });
        match asked {
            None => self.say(key, strings::NOTHING_TO_PASTE),
            Some((_, targets, _)) if targets.is_empty() => self.say(key, strings::NOTHING_SELECTED),
            Some((_, _, offered)) if offered.is_empty() => self.say(key, strings::NO_PROPERTIES),
            Some((source, targets, offered)) => {
                let default = self.prefs.paste_default();
                let previous = self.prefs.paste_previous();
                let visible: Vec<paste::Prop> = offered
                    .iter()
                    .flat_map(|(_, props)| props.iter().copied())
                    .collect();
                let kind = Kind::PasteProperties {
                    source: Box::new(source),
                    targets,
                    ticked: default.properties(&visible, &previous),
                    offered,
                    previous,
                    default,
                    highlighted: 0,
                };
                self.questions.push_back((Some(key), Question::new(kind)));
            }
        }
    }

    /// Puts one property of the copied cue on those of the selected cues that take it.
    fn paste_only(&mut self, key: DocKey, prop: paste::Prop, text: &str) {
        if self.locked(key) {
            return;
        }
        let command = self.with(key, |doc, window| {
            let Some(source) = paste::source(text) else {
                return Some(Err(strings::NOTHING_TO_PASTE));
            };
            let targets = window.selected(doc);
            let cues: Vec<_> = targets.iter().filter_map(|id| doc.store.cue(*id)).collect();
            Some(paste::command(&doc.store, &[prop], &source, &cues).ok_or(strings::NO_PROPERTIES))
        });
        match command {
            Some(Ok(command)) => self.edit(key, command, None),
            Some(Err(why)) => self.say(key, why),
            None => {}
        }
    }

    fn copy(&mut self, ctx: &Context, key: DocKey) -> bool {
        let selected = self.selected(key);
        self.copy_cues(ctx, key, &selected)
    }

    fn copy_list(&mut self, ctx: &Context, key: DocKey, list: CueListId) -> bool {
        let list = self.doc(key).and_then(|doc| doc.store.list(list));
        let cues: Vec<CueId> =
            list.map_or_else(Vec::new, |l| l.cues.iter().map(|c| c.id).collect());
        self.copy_cues(ctx, key, &cues)
    }

    fn copy_cues(&mut self, ctx: &Context, key: DocKey, cues: &[CueId]) -> bool {
        let text = self.doc(key).and_then(|doc| cues::copy(&doc.store, cues));
        let first = self.doc(key).and_then(|d| {
            d.store
                .cue(*cues::top_level(&d.store, cues).first()?)
                .cloned()
        });
        let copied = text.is_some();
        if let Some(text) = text {
            ctx.copy_text(text);
            self.copied = first.map(Box::new);
            // A paste from now on is of these cues, not the one asked for before.
            if let Some(window) = self.window_mut(key) {
                window.paste_for = None;
            }
        }
        copied
    }

    /// Deletes the chosen cues; asks first while another person can edit the show, as nobody can
    /// then count on undoing it.
    fn delete(&mut self, key: DocKey) {
        let cues = self.selected(key);
        if cues.is_empty() || !self.doc(key).is_some_and(Doc::shares_editing) {
            return self.delete_cues(key, &cues);
        }
        let window = self.window_mut(key).and_then(|w| w.acting_in);
        let question = Question::new(Kind::DeleteForGood { cues, window });
        self.questions.push_back((Some(key), question));
    }

    fn delete_cues(&mut self, key: DocKey, selected: &[CueId]) {
        let Some((command, next)) = self
            .doc(key)
            .and_then(|doc| cues::delete(&doc.store, selected))
        else {
            return;
        };
        self.edit(key, command, None);
        if let Some(next) = next {
            self.with(key, |doc, window| {
                window.select(doc, &[next]);
                Some(())
            });
            self.choose(key);
        }
    }

    fn add(&mut self, key: DocKey, kind: &str) {
        self.add_at(key, kind, None, None);
    }

    /// Adds a cue of `kind` where it was dropped (`at` in a list, `tile` in a cart), else after
    /// the selection or on the empty tile chosen.
    fn add_at(
        &mut self,
        key: DocKey,
        kind: &str,
        at: Option<openlab_core::Position>,
        tile: Option<openlab_core::CartPosition>,
    ) {
        let made = self.with(key, |doc, window| {
            let selected = window.selected(doc);
            let tile = tile.or(window.chosen_tile);
            Some(cues::add(
                &doc.store,
                window.list,
                &selected,
                kind,
                at,
                tile,
            ))
        });
        match made {
            Some(Ok((command, id))) => {
                self.edit(key, command, None);
                if let Some(window) = self.window_mut(key) {
                    window.awaited.made = vec![id];
                }
            }
            Some(Err(why)) => self.say(key, why),
            None => {}
        }
    }

    /// Sets one property on every selected cue, from what the first of them has.
    fn set_selected(
        &mut self,
        key: DocKey,
        property: impl FnOnce(&openlab_core::Cue) -> CueProperty,
    ) {
        let selected = self.selected(key);
        let command = self.doc(key).and_then(|doc| {
            let first = doc.store.cue(*selected.first()?)?;
            cues::set_all(&selected, property(first))
        });
        if let Some(command) = command {
            self.edit(key, command, None);
        }
    }

    fn layout(&mut self, key: DocKey, change: impl FnOnce(&mut crate::prefs::Layout)) {
        let Some(window) = self.window_mut(key) else {
            return;
        };
        change(&mut window.layout);
        let layout = window.layout.clone();
        let ours = self.doc(key).filter(|d| !d.is_remote());
        let path = ours.and_then(|d| d.store.document.path.clone());
        if let Some(path) = path {
            self.prefs.set_layout(&path, layout);
        }
    }

    /// Sends what is being typed before `action`, which must have it. True when a field of a
    /// window must be drawn once more to send it: `action` is carried out after that drawing
    /// ([`Self::typed_drawn`]).
    fn types_first(
        &mut self,
        ctx: &Context,
        keys: &[DocKey],
        of: Option<DocKey>,
        action: Action,
    ) -> bool {
        let mut waiting = Vec::new();
        let mut refused = false;
        let since: Vec<_> = (keys.iter())
            .filter(|k| self.holds(**k, action))
            .map(|k| (*k, self.refusals_for(*k, action)))
            .collect();
        // An action that has had its wait is not asked for another.
        if self.waited {
            for &key in keys {
                refused |= self.finish_typing(ctx, key) && self.holds(key, action);
            }
            // Only drawn so far: the engine has still to answer.
            let since = std::mem::take(&mut self.typed_since);
            return refused || self.answers_first(since, of, action);
        }
        for &key in keys {
            // As on the Mac, Save leaves what is typed in Workspace Settings and the editors
            // typed, and in Show Mode nothing typed there goes into the running show.
            let saves = matches!(
                action,
                Action::Save | Action::SaveAs | Action::StoreTemplate
            );
            let settings = !saves && !self.doc(key).is_some_and(Doc::show_mode);
            if let Some(window) = self.window_mut(key) {
                let editors = !matches!(action, Action::ShowMode);
                let fields = settings && window.settings.ask_end(editors);
                if window.inspector.ask_list_end() || fields {
                    waiting.push(key);
                }
            }
            refused |= self.finish_typing(ctx, key) && self.holds(key, action);
        }
        // A refused value stops the action, and says why.
        if refused {
            for window in &mut self.windows {
                window.settings.forget_end();
                window.inspector.forget_list_end();
            }
            return true;
        }
        if waiting.is_empty() {
            return self.answers_first(since, of, action);
        }
        self.after_typing = Some(AfterTyping {
            since,
            waiting,
            key: of,
            action,
        });
        ctx.request_repaint();
        true
    }

    /// `key`'s windows have been drawn since [`Self::types_first`] asked them to end their typing.
    /// Once all have, the action is carried out, unless one refused what was typed: it then says
    /// why and stays, as the macOS app stops a close once.
    pub(super) fn typed_drawn(&mut self, ctx: &Context, key: DocKey) {
        let mut refused = false;
        let action = self.after_typing.as_ref().map(|a| a.action);
        let holds = action.is_none_or(|action| self.holds(key, action));
        if let Some(window) = self.window_mut(key) {
            window.inspector.list_ended();
            refused = window.settings.ended() && holds;
        }
        let open: Vec<DocKey> = self.windows.iter().map(|w| w.key).collect();
        let Some(after) = &mut self.after_typing else {
            return;
        };
        after.waiting.retain(|k| *k != key && open.contains(k));
        if refused {
            self.after_typing = None;
            // The other workspaces' windows are not waited for either.
            for window in &mut self.windows {
                window.settings.forget_end();
                window.inspector.forget_list_end();
            }
        } else if after.waiting.is_empty()
            && let Some(after) = self.after_typing.take()
        {
            // At most one drawing: what could not be ended does not put the action off again.
            self.typed_since = after.since;
            self.act_typed(ctx, after.key, after.action);
        }
        ctx.request_repaint();
    }

    /// Carries out an action whose typing has been sent before.
    fn act_typed(&mut self, ctx: &Context, key: Option<DocKey>, action: Action) {
        self.waited = true;
        self.act(ctx, key, action);
        self.waited = false;
    }

    /// Whether what is typed in `key`'s windows can hold `action` back. Another computer's show
    /// goes on there: its window closes whatever its host says of the last edit, and `leave.rs`
    /// alone gives the host its time to answer (the Mac's `leave` and `prepareToQuit`).
    fn holds(&self, key: DocKey, action: Action) -> bool {
        !leaves(action) || !self.doc(key).is_some_and(Doc::is_remote)
    }

    /// [`Self::refusals`], and the settings' for what ends the typing there too.
    fn refusals_for(&self, key: DocKey, action: Action) -> u64 {
        let settings = self.doc(key).map_or(0, |d| d.settings_refused);
        self.refusals(key) + if leaves(action) { settings } else { 0 }
    }

    /// Holds a Save, Close or Quit back until the engine has answered the edits sent before it;
    /// for good when one was refused `since` its typing was ended, as the Mac's does
    /// (`commitPendingEdits`). True: it is not to be carried out now.
    fn answers_first(
        &mut self,
        since: Vec<(DocKey, u64)>,
        key: Option<DocKey>,
        action: Action,
    ) -> bool {
        if !leaves(action) && !matches!(action, Action::Save | Action::SaveAs) {
            return false;
        }
        let refused = |(k, before): &(DocKey, u64)| self.refusals_for(*k, action) > *before;
        if since.iter().any(refused) {
            return true;
        }
        let (last, at) = (self.client.last_asked(), self.now());
        let held = &mut self.after_answers;
        // Asked for again while it waits, it is still one.
        if let Some(same) = held.iter_mut().find(|h| h.key == key && h.action == action) {
            same.last = last;
            return true;
        }
        let settings = leaves(action);
        if !(since.iter()).any(|(k, _)| self.client.edits_out(*k, last, settings)) {
            return false;
        }
        held.push(AfterAnswers {
            since,
            last,
            at,
            key,
            action,
        });
        true
    }

    /// Carries out what [`Self::answers_first`] held back, in the order asked for, once its edits
    /// are answered. One refused drops it, and the refusal is in the workspace's footer.
    pub(super) fn typed_answered(&mut self, ctx: &Context) {
        let now = self.now();
        while let Some(first) = self.after_answers.first() {
            let out = first.since.iter().any(|(key, _)| {
                // A Save in another computer's show has no deadline of its own.
                let gives_up = self.doc(*key).is_some_and(|d| {
                    d.is_remote() && (d.link_down() || now - first.at >= REMOTE_ANSWER_WAIT)
                });
                !gives_up
                    && self
                        .client
                        .edits_out(*key, first.last, leaves(first.action))
            });
            if out {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return;
            }
            let after = self.after_answers.remove(0);
            let gone = after.key.is_some_and(|key| self.doc(key).is_none());
            // A workspace gone meanwhile has none.
            let refused = (after.since.iter())
                .any(|(key, before)| self.refusals_for(*key, after.action) > *before);
            if !gone && !refused {
                self.act_typed(ctx, after.key, after.action);
            }
        }
    }

    /// Sends what is being typed in the inspector, a cell or the notes, which need no drawing.
    /// True when what was typed was refused.
    fn finish_typing(&mut self, ctx: &Context, key: DocKey) -> bool {
        let refusals = |app: &Self| {
            let window = app.windows.iter().find(|w| w.key == key);
            window.map_or(0, |w| w.refusals)
        };
        let before = refusals(self);
        self.viewed(ctx, key, |view| {
            inspector::commit_now(view);
            super::effect_window::commit_now(view);
        });
        refusals(self) > before
    }

    /// Show Mode has come on by the engine's word (a remote's OSC), not by the operator here: what is typed
    /// is sent, as the app's own switch sends it. The mode is on by now and is not held up: words refused
    /// are named in the footer and the log, and notes go to their file.
    pub(super) fn send_typed_before_show_mode(&mut self, ctx: &Context) {
        let came = |app: &Self, w: &super::window::Window| {
            let on = |d: &&Doc| d.show_mode() && !d.is_remote();
            !w.show_mode_seen() && app.client.doc(w.key).filter(on).is_some()
        };
        let keys: Vec<_> = (self.windows.iter())
            .filter(|w| came(self, w))
            .map(|w| w.key)
            .collect();
        for key in keys {
            let Some(window) = self.window_mut(key) else {
                continue;
            };
            let typed = inspector::half_typed(window, false);
            let mut lost = inspector::half_typed(window, true);
            self.set_sending_typed(key, true);
            if self.finish_typing(ctx, key) {
                lost.extend(typed);
            }
            self.set_sending_typed(key, false);
            if !lost.is_empty() {
                self.say(key, strings::typed_not_saved(&lost));
            }
        }
    }

    fn set_sending_typed(&mut self, key: DocKey, on: bool) {
        if let Some(doc) = self.client.doc_mut(key) {
            doc.sending_typed = on;
        }
    }

    /// Does something with a workspace's window as its drawing would, and carries out what it asks.
    fn viewed(&mut self, ctx: &Context, key: DocKey, act: impl FnOnce(&mut View<'_>)) {
        let mut out = Vec::new();
        if let (Some(doc), Some(window)) = (
            self.client.doc(key),
            self.windows.iter_mut().find(|w| w.key == key),
        ) {
            let mut view = View {
                doc,
                win: window,
                out: &mut out,
                look: Look::of(ctx.theme() == eframe::egui::Theme::Dark),
                bound: self.client.is_bound(key),
                recent: &[],
                copied: self.copied.as_deref(),
                connect: false,
                desktops: (false, false),
                answered: true,
                now: 0.0,
            };
            act(&mut view);
        }
        self.carry_out(ctx, key, out);
    }

    /// Asks the system for the clipboard, for `what`, else to paste its cues beside the selection.
    fn ask_paste(&mut self, ctx: &Context, key: DocKey, what: Option<PasteFor>) {
        let frame = ctx.cumulative_frame_nr_for(ViewportId::ROOT);
        let now = self.now();
        if let Some(window) = self.window_mut(key) {
            window.paste_for = what.map(|what| (frame, now, what));
        }
        let to = match what {
            // The sidebar's and the menu's field are the workspace window's.
            Some(PasteFor::List(_) | PasteFor::Field) => ctx.viewport_id(),
            _ => self.paste_viewport(ctx, key),
        };
        ctx.send_viewport_cmd_to(to, ViewportCommand::RequestPaste);
    }

    /// Whether text can be pasted back into the field a menu was opened from: a field opened
    /// again starts from the stored text, so not before the engine has answered what was typed.
    fn takes_text(&self, key: DocKey) -> bool {
        let last = self.client.last_asked();
        self.doc(key).is_some_and(|d| !d.show_mode()) && !self.client.edits_out(key, last, true)
    }

    pub(super) fn act(&mut self, ctx: &Context, key: Option<DocKey>, action: Action) {
        match action {
            Action::New => return self.new_workspace(),
            Action::Open => {
                self.pick(Wanted::Workspace, Purpose::Open);
                return;
            }
            Action::OpenRecent(at) => {
                let Some(path) = self.prefs.recent().get(at).cloned() else {
                    return;
                };
                // The disk may have stopped answering since the list was drawn: said under the
                // list, and the launcher stays (AppController.swift:278-284).
                if key.is_none() && self.recent_check.state(&path) == Reach::Unreachable {
                    self.launcher_notice = Some(path);
                    return;
                }
                return self.open(path.into(), None);
            }
            Action::Help => {
                let title = strings::HELP_ITEM;
                return self.help_says(key, title, strings::NO_HELP);
            }
            Action::CrashReports => return self.show_crash_reports(key),
            Action::Licences => return self.show_licences(key),
            Action::BlackOutDesktops => return self.change_desktops(true),
            Action::RestoreDesktops => return self.change_desktops(false),
            Action::ClearRecent => return self.prefs.clear_recent(),
            Action::ForgetRecent(at) => return self.prefs.forget(at),
            Action::Recover => return self.recover(false),
            Action::NewFromQlab => return self.new_from_qlab(),
            Action::ChooseTemplate => return self.choose_template(),
            Action::ManageTemplates => return self.manage_templates(),
            Action::ListTemplates => return self.list_templates(),
            Action::FromTemplate(at) => return self.open_listed(at),
            Action::TemplateReturn => return self.template_return(),
            Action::Panic => return self.panic(key),
            Action::Connect => {
                if self.connect_blocked() {
                    self.say_to(key, strings::collab::CONNECT_BLOCKED);
                } else {
                    self.open_connect();
                }
                return;
            }
            Action::Preferences => return self.preferences.open(ctx, key),
            Action::LookForUpdate => return self.look_for_update(key),
            Action::TimecodeStatus => return self.timecode_status.open(ctx),
            Action::Launcher => {
                self.launcher_open = true;
                return;
            }
            Action::Minimize | Action::Zoom | Action::FullScreen => {
                let id = key.map_or(ViewportId::ROOT, |k| self.viewport_of(k));
                return window_command(ctx, id, action);
            }
            Action::BringAllToFront => {
                // The window the command came from last, so it is the front one.
                for at in (0..self.windows.len()).rev() {
                    let id = self.viewport(at);
                    ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
                }
                if let Some(key) = key {
                    self.focus(ctx, key);
                }
                return;
            }
            Action::Quit | Action::CloseAll => {
                let keys: Vec<DocKey> = self.windows.iter().map(|w| w.key).collect();
                if self.types_first(ctx, &keys, None, action) {
                    return;
                }
                return if action == Action::Quit {
                    self.leave(None)
                } else {
                    self.close_all()
                };
            }
            _ => {}
        }
        let Some(key) = key else { return };
        if let Some(doc) = self.doc(key).filter(|d| d.is_remote()) {
            let code = match action {
                _ if actions::is_host_only(action) => Some(ErrorCode::HostOnly),
                // The flag and the notes are for those who may only watch, too.
                Action::ToggleFlag | Action::EditNotes if !doc.notes_locked() => None,
                _ if actions::is_edit(action) => doc.edit_refusal(),
                Action::LoadToTime => doc.control_refusal(),
                _ => None,
            };
            if self.refuses(key, code) {
                return;
            }
        } else if actions::is_edit(action) && self.locked(key) {
            return;
        }
        match action {
            Action::Close => {
                if !self.types_first(ctx, &[key], Some(key), action) {
                    self.leave(Some(key));
                }
            }
            Action::Save | Action::SaveAs => {
                if !self.types_first(ctx, &[key], Some(key), action) {
                    self.save(key, action == Action::SaveAs, false);
                }
            }
            Action::SaveAsTemplate => self.save_as_template(key),
            Action::StoreTemplate => {
                // What was refused is counted: the sheet says it, and nothing is saved.
                if !self.types_first(ctx, &[key], Some(key), action) || self.after_typing.is_none()
                {
                    self.store_template(key);
                }
            }
            Action::Find | Action::FindNext | Action::FindPrevious => {
                if self.in_show_mode(key) {
                    return;
                }
                let open = self.with(key, |_, window| {
                    let typing_here = window.find.typing;
                    let open = window.find.open;
                    if action == Action::Find || !open {
                        window.load_bar.close();
                        window.find.toggle(typing_here);
                    }
                    Some(open)
                });
                if action != Action::Find && open == Some(true) {
                    self.find_step(key, Some(action == Action::FindNext));
                }
            }
            Action::Undo | Action::Redo => {
                if let Some(window) = self.window_mut(key) {
                    window.sent.clear();
                    window.settings.undone();
                }
                let typed = self.window_mut(key).and_then(|w| w.inspector.sent_words());
                let call = if action == Action::Undo {
                    self.client.undo(key)
                } else {
                    self.client.redo(key)
                };
                if let Some(typed) = typed {
                    self.then(call.clone(), move |app, answer| {
                        let window = app.window_mut(key).filter(|_| answer.is_ok());
                        if let Some(window) = window {
                            window.inspector.follow(&typed);
                        }
                    });
                }
                if action == Action::Redo
                    && let Some((doc, window)) = self
                        .client
                        .doc(key)
                        .zip(self.windows.iter_mut().find(|w| w.key == key))
                {
                    window.awaited.redo(call, &doc.store, window.list);
                }
            }
            Action::Copy => {
                self.copy(ctx, key);
            }
            Action::Cut => {
                if self.copy(ctx, key) {
                    self.delete(key);
                }
            }
            Action::Paste => self.ask_paste(ctx, key, None),
            Action::PasteProperties => self.ask_paste(ctx, key, Some(PasteFor::Properties)),
            Action::PasteLevels => {
                self.ask_paste(ctx, key, Some(PasteFor::Only(paste::Prop::Levels)));
            }
            Action::PasteFadeShape => {
                self.ask_paste(ctx, key, Some(PasteFor::Only(paste::Prop::BuiltInFades)));
            }
            Action::PasteText | Action::PasteMatchStyle => {
                if self.takes_text(key)
                    && let Some(field) = super::typing::left_for_menu(ctx)
                {
                    super::typing::send_back(ctx, field, None);
                    if action == Action::PasteMatchStyle {
                        super::format::paste_plain(ctx);
                    }
                    self.ask_paste(ctx, key, Some(PasteFor::Field));
                }
            }
            Action::Format(item) => {
                if !self.in_show_mode(key)
                    && let Some(field) = super::typing::left_for_menu(ctx)
                    && let Some(window) = self.window_mut(key)
                {
                    window.inspector.ask_format_in(field, Ask::Item(item));
                    ctx.request_repaint();
                }
            }
            Action::CutText | Action::CopyText | Action::SelectText => {
                if self.takes_text(key)
                    && let Some(field) = super::typing::left_for_menu(ctx)
                {
                    let event = match action {
                        Action::CutText => Some(Event::Cut),
                        Action::CopyText => Some(Event::Copy),
                        _ => None,
                    };
                    super::typing::send_back(ctx, field, event);
                    if action == Action::SelectText {
                        super::cue_list::select_all(ctx, field);
                    }
                }
            }
            Action::ShuffleGroup => {
                let command = self.with(key, |doc, window| {
                    let (group, _) = cues::playlist(&doc.store, window.selection.one()?)?;
                    cues::shuffle(&doc.store, group)
                });
                if let Some(command) = command {
                    self.edit(key, command, None);
                }
            }
            Action::TakeLevels | Action::TakeGeometry => {
                self.viewed(ctx, key, |view| {
                    if action == Action::TakeLevels {
                        inspector::take_levels(view);
                    } else {
                        inspector::take_geometry(view);
                    }
                });
            }
            Action::OpenTarget | Action::RevealTarget => {
                let file = self.with(key, |doc, window| {
                    cue_file(doc, window.selection.one()?)
                        .filter(|f| action == Action::RevealTarget || f.opens && !doc.show_mode())
                });
                match file {
                    Some(file) if action == Action::OpenTarget => (self.open_file)(file.path),
                    Some(file) => (self.reveal_file)(file.path),
                    None => {}
                }
            }
            Action::ShowWorkspace => self.show_workspace(key),
            Action::EditTemplate => {
                // What is typed for the type shown until now is that type's.
                if self.types_first(ctx, &[key], Some(key), action) {
                    return;
                }
                self.with(key, |doc, window| {
                    let cue = *window.selected(doc).first()?;
                    window
                        .settings
                        .pick_template(doc.store.cue(cue)?.kind.type_name());
                    window.settings_page = super::settings::Page::Templates;
                    window.settings.open_in_front(&mut window.settings_open);
                    Some(())
                });
            }
            Action::HighlightRelated => {
                if self.in_show_mode(key) {
                    return;
                }
                let now = self.with(key, |doc, window| {
                    window.related.on = !window.related.on;
                    Some((doc.store.workspace().id, window.related.on))
                });
                if let Some((show, on)) = now {
                    self.prefs.set_highlights(show, on);
                }
            }
            Action::Delete => self.delete(key),
            Action::Add(kind) => self.add(key, kind),
            Action::EditMode | Action::ShowMode => {
                let on = action == Action::ShowMode;
                if on && self.types_first(ctx, &[key], Some(key), action) {
                    return;
                }
                if !on {
                    self.finish_typing(ctx, key);
                }
                self.client.tell(key, Request::SetShowMode { on });
            }
            Action::CopyMedia => {
                self.viewed(ctx, key, super::show_tools::start_copy);
            }
            // The question keeps the cues it is about: a list window's selection is its own only
            // while this runs, and the answer comes later.
            Action::Renumber => {
                let cues = self.selected(key);
                let mut question = Question::with(Kind::Renumber { cues }, "1".to_owned());
                let step = self
                    .doc(key)
                    .map_or(1.0, |d| d.store.workspace().settings.auto_number_increment);
                question.second = step.to_string();
                self.questions.push_back((Some(key), question));
            }
            Action::DeleteNumbers => {
                let selected = self.selected(key);
                let command = self
                    .doc(key)
                    .and_then(|d| cues::clear_numbers(&d.store, &selected));
                if let Some(command) = command {
                    self.edit(key, command, None);
                }
            }
            Action::LoadToTime => {
                if self.in_show_mode(key) {
                    return;
                }
                if let Some(window) = self.window_mut(key) {
                    window.find.close();
                    window.load_bar.toggle();
                }
            }
            Action::SelectCue | Action::MovePlayheadToCue => {
                let kind = if action == Action::SelectCue {
                    let standby = self.with(key, |doc, window| {
                        doc.store.playhead(doc.store.go_from(window.own_list()))
                    });
                    Kind::SelectCue {
                        standby: standby.is_some(),
                    }
                } else {
                    Kind::MovePlayhead
                };
                self.questions.push_back((Some(key), Question::new(kind)));
            }
            Action::MoveUp | Action::MoveDown => {
                let selected = self.selected(key);
                let down = action == Action::MoveDown;
                let command = self
                    .doc(key)
                    .and_then(|d| cues::nudge(&d.store, &selected, down));
                if let Some(command) = command {
                    self.edit(key, command, None);
                }
            }
            Action::CycleContinue => {
                // A cue in a cart does not continue (the engine refuses the edit): the key does nothing.
                let cart = self.with(key, |doc, window| {
                    Some(doc.store.list(window.list).is_some_and(|l| l.is_cart()))
                });
                if cart != Some(true) {
                    self.set_selected(key, |cue| CueProperty::ContinueMode {
                        value: match cue.continue_mode {
                            ContinueMode::DoNotContinue => ContinueMode::AutoContinue,
                            ContinueMode::AutoContinue => ContinueMode::AutoFollow,
                            ContinueMode::AutoFollow => ContinueMode::DoNotContinue,
                        },
                    });
                }
            }
            Action::ToggleFlag => self.set_selected(key, |cue| CueProperty::Flagged {
                value: !cue.flagged,
            }),
            Action::CycleTargetType => {
                let selected = self.selected(key);
                let command = self
                    .doc(key)
                    .and_then(|d| cues::cycle_target_type(&d.store, &selected));
                match command {
                    Some(command) => self.edit(key, command, None),
                    None => self.say(key, strings::NO_TARGET_TYPE),
                }
            }
            Action::PlayheadNext | Action::PlayheadPrevious => {
                let down = action == Action::PlayheadNext;
                self.step(ctx, key, |store, window, from| {
                    transport::playhead_by_row(store, from, &window.rows, down)
                });
            }
            Action::NextSequence | Action::PreviousSequence => {
                let next = action == Action::NextSequence;
                self.step(ctx, key, |store, window, from| {
                    transport::playhead_by_sequence(store, window.list, from, next)
                });
            }
            Action::SelectNext => self.arrow(ctx, key, true, false),
            Action::SelectPrevious => self.arrow(ctx, key, false, false),
            Action::ToggleInspector => self.layout(key, |l| l.inspector = !l.inspector),
            Action::ToggleToolbar => self.layout(key, |l| l.toolbar = !l.toolbar),
            // The GO area takes the cue toolbar with it; the toolbar keeps its own toggle.
            Action::ToggleMasthead => self.layout(key, |l| {
                l.masthead = !l.masthead;
                l.toolbar = l.masthead;
            }),
            Action::ToggleToolbox => self.layout(key, |l| l.toolbox = !l.toolbox),
            Action::ToggleSidebar => self.layout(key, |l| l.sidebar = !l.sidebar),
            Action::ShowLists | Action::ShowActive | Action::SwitchSidebar => {
                self.layout(key, |l| l.sidebar = true);
                if let Some(window) = self.window_mut(key) {
                    window.sidebar_tab = match (action, window.sidebar_tab) {
                        (Action::ShowLists, _) | (Action::SwitchSidebar, SidebarTab::Active) => {
                            SidebarTab::Lists
                        }
                        _ => SidebarTab::Active,
                    };
                }
            }
            Action::FollowSelection => {
                let Some(doc) = self.client.doc_mut(key).filter(|d| d.is_remote()) else {
                    return;
                };
                match doc.control_refusal() {
                    // Nothing moves until a cue is chosen, or the playhead goes on.
                    None => doc.follows_here = Some(!doc.follows_selection()),
                    Some(code) => {
                        let text = strings::collab::refused_for(code);
                        doc.refuse(text, Some(code));
                    }
                }
            }
            _ if self.in_window(key, action) => {}
            _ => {
                let selected = self.selected(key);
                let messages = self
                    .with(key, |doc, window| {
                        let store = &doc.store;
                        // GO fires the list it is on, which the window need not show.
                        let list = store.go_from(window.list);
                        Some(transport::messages(store, list, &selected, action))
                    })
                    .unwrap_or_default();
                let messages = self.as_seen(key, messages, ctx.input(|i| i.time));
                // Previews are stopped with messages of their own: a batch names a cue once.
                let (previews, rest): (Vec<_>, Vec<_>) = messages
                    .into_iter()
                    .partition(|m| matches!(m, TransportAction::StopPreview { .. }));
                for stop in previews {
                    self.client.transport(key, stop);
                }
                if !rest.is_empty() {
                    self.client.transport_all(key, rest);
                }
            }
        }
    }

    /// Beside other people a GO says what its operator saw standing by, as somebody else may have
    /// moved the playhead, or pressed GO, as they did. One for a cue nobody knows is not sent.
    fn as_seen(
        &mut self,
        key: DocKey,
        messages: Vec<TransportAction>,
        now: f64,
    ) -> Vec<TransportAction> {
        let Some(doc) = self.client.doc_mut(key) else {
            return messages;
        };
        // With nobody else about there is nothing to mistake.
        if !doc.others_here() {
            return messages;
        }
        let names = |message| match message {
            TransportAction::Go { list, audition } => {
                let go = doc.store.go_seen(list, audition, now);
                if go.is_none() {
                    doc.not_known();
                }
                go
            }
            message => Some(message),
        };
        messages.into_iter().filter_map(names).collect()
    }

    /// The commands that change only what the window shows.
    fn in_window(&mut self, key: DocKey, action: Action) -> bool {
        let mut jump = None;
        let mut live = None;
        let mut audition = None;
        let mut file_of = None;
        let done =
            self.with(key, |doc, window| {
                match action {
                    Action::LiveFadePreview => live = Some(!doc.store.document.live_fade_preview),
                    // Of the workspace, off when it is opened.
                    Action::AlwaysAudition => audition = Some(!doc.store.always_audition()),
                    // The points of a Fade's path while its canvas has the keys, else the cues.
                    Action::SelectAll if window.inspector.select_points() => {}
                    Action::SelectAll => {
                        let all: Vec<CueId> = window.rows.all().iter().map(|r| r.cue).collect();
                        window.selection.set_all(&all);
                    }
                    Action::Warnings | Action::Log => {
                        super::status::open(window, super::status::Page::Warnings);
                    }
                    Action::About => window.about_open = true,
                    Action::Settings => window.settings.open_in_front(&mut window.settings_open),
                    Action::SettingsPage(page) => {
                        window.settings_page = page;
                        window.settings.open_in_front(&mut window.settings_open);
                    }
                    Action::Overrides => {
                        window.settings.overrides_open = !window.settings.overrides_open
                    }
                    Action::FindMissing => {
                        window.settings.missing = Some(super::missing_files::State::default());
                    }
                    Action::NextTab | Action::PreviousTab => {
                        let inspected = window.inspected_list();
                        window.inspector.step_tab(
                            doc,
                            &window.selection,
                            inspected,
                            action == Action::NextTab,
                        );
                    }
                    Action::OpenGroups | Action::CloseGroups => {
                        let open = action == Action::OpenGroups;
                        for id in doc.store.index().list_order(window.list) {
                            if doc.store.cue(id).is_some_and(|c| {
                                matches!(c.kind, openlab_core::CueKind::Group { .. })
                            }) {
                                window.rows.set_open(id, open);
                            }
                        }
                    }
                    Action::Edit(field) if window.selection.len() > 1 => {
                        window.edit_in_inspector(doc, field);
                    }
                    Action::Edit(field) => {
                        let cue = window.selection.lead()?;
                        let cart = doc.store.list(window.list)?.is_cart();
                        let has_media = doc.store.cue(cue)?.kind.has_media();
                        // A file cue's target is chosen, not typed.
                        if field == cues::Field::Target && has_media {
                            file_of = (!cart).then_some(cue);
                        } else {
                            window.edit_cell(doc, cue, field);
                        }
                    }
                    Action::EditNotes => {
                        // The inspector shows the workspace window's cues, not a list window's.
                        if window.acting_in.is_none() {
                            window.layout.inspector = true;
                            window.inspector.open(inspector::Tab::Basics);
                            window.inspector.focus_notes = true;
                        }
                    }
                    Action::JumpToTargets => {
                        let cue = doc.store.cue(window.selection.lead()?)?;
                        jump = Some(cue.kind.cue_target()?);
                    }
                    _ => return None,
                }
                Some(())
            });
        if let Some(target) = jump {
            self.show_target(key, target);
        }
        if let Some(cue) = file_of {
            self.choose_file(key, cue);
        }
        if let Some(on) = live {
            self.client.tell(key, Request::SetLiveFadePreview { on });
        }
        if let Some(on) = audition {
            let call = self.client.set_always_audition(key, on);
            self.then(call, move |app, answer| {
                if let Some(doc) = app.client.doc_mut(key) {
                    doc.store.always_audition_answered(answer.is_ok());
                }
            });
        }
        done.is_some() || matches!(action, Action::Edit(_) | Action::JumpToTargets)
    }

    pub(super) fn reply(
        &mut self,
        ctx: &Context,
        doc: Option<DocKey>,
        mut question: Question,
        reply: Reply,
    ) {
        let yes = reply == Reply::Yes;
        // The save sheet stays until its template is saved.
        if matches!(question.kind, Kind::SaveTemplate(_)) {
            if let (Some(key), true) = (doc, yes) {
                self.questions.push_front((doc, question));
                self.act(ctx, Some(key), Action::StoreTemplate);
            }
            return;
        }
        // Asks again with why it cannot be.
        let mut again = None;
        // The sheet stays up after what it was asked for (Save Notes).
        let mut stay = false;
        match &question.kind {
            // The stage's is asked, and answered, over the settings window.
            Kind::Problem { .. } | Kind::DeleteStage { .. } => {}
            // Asked and answered over their own window, or above.
            Kind::DeleteTemplate { .. }
            | Kind::ReplaceTemplate { .. }
            | Kind::SaveTemplate(_)
            | Kind::ForgetHost { .. } => {}
            Kind::QuitPlaying
            | Kind::ClosePlaying
            | Kind::CloseShowMode { .. }
            | Kind::QuitShowMode => self.leave_answer(doc, yes, None),
            Kind::Unsaved { .. } => {
                let discard = reply == Reply::Discard;
                self.leave_answer(doc, reply != Reply::No, Some(discard));
            }
            Kind::CloseCue { cue, number, .. } => {
                self.close_cue_answer(doc, *cue, number, reply.clone());
            }
            Kind::Recovery { path, .. } => {
                use openlab_core::protocol::RecoveryChoice;
                let choice = match reply {
                    Reply::Yes => RecoveryChoice::Restore,
                    Reply::Discard => RecoveryChoice::Ignore,
                    _ => return,
                };
                self.open(path.into(), Some(choice));
            }
            Kind::QlabImport(choices) => {
                if yes {
                    let choices = choices.clone();
                    self.import_qlab(&choices);
                }
            }
            Kind::Recover { entries } => match reply {
                Reply::OpenAutosave(at) => {
                    if let Some(entry) = entries.get(at) {
                        self.open_autosave(entry);
                    }
                }
                Reply::DeleteAutosave(at) => {
                    if let Some(entry) = entries.get(at) {
                        self.delete_autosave(entry);
                    }
                }
                _ => {}
            },
            Kind::MissingFile(choice) => {
                if let (Some(key), Reply::UseFile(at)) = (doc, &reply) {
                    self.use_found_file(key, choice, *at);
                }
            }
            Kind::QlabNotes(notes) if reply == Reply::SaveNotes => {
                self.save_notes(notes);
                stay = true;
            }
            // The cue standing by now: a GO may have moved the playhead since it was asked.
            Kind::SelectCue { .. } if reply == Reply::Playhead => {
                if let Some(key) = doc
                    && let Some(cue) = self.with(key, |doc, window| {
                        doc.store.playhead(doc.store.go_from(window.list))
                    })
                {
                    self.choose_cue(key, cue);
                }
            }
            // What the pop-up chose stays for the next sheets, whether this one pastes or not.
            Kind::PasteProperties { default, .. } if !yes => self.prefs.set_paste_default(*default),
            _ if !yes => {}
            Kind::OpenCue { cue, number, .. } => {
                if let Some(key) = doc {
                    self.start_open_cue(key, *cue, number.clone());
                }
            }
            Kind::Renumber { cues } => {
                let number = |text: &str| text.trim().parse::<f64>().ok().filter(|n| n.is_finite());
                let (start, step) = (number(&question.text), number(&question.second));
                match (doc, start, step) {
                    (Some(key), Some(start), Some(increment))
                        if start >= 0.0 && increment > 0.0 =>
                    {
                        let ids: Vec<CueId> = self
                            .doc(key)
                            .map(|d| {
                                let alive = cues.iter().filter(|id| d.store.cue(**id).is_some());
                                alive.copied().collect()
                            })
                            .unwrap_or_default();
                        if !ids.is_empty() {
                            let command = Command::Renumber {
                                ids,
                                start,
                                increment,
                                prefix: question.prefix.clone(),
                                suffix: question.suffix.clone(),
                            };
                            self.edit(key, command, None);
                        }
                    }
                    _ => again = Some(strings::RENUMBER_BAD),
                }
            }
            // The sheet closes and a notice says why nothing was chosen, as the Mac's does.
            Kind::SelectCue { .. } | Kind::MovePlayhead => {
                let text = question.text.trim();
                if let Some(key) = doc {
                    let found = self.with(key, |doc, window| {
                        let shown = doc.store.list(window.list)?;
                        cues::numbered(&shown.cues, text).map(|c| c.id)
                    });
                    match found {
                        _ if text.is_empty() => self.say(key, strings::PROMPT_EMPTY),
                        None => self.say(key, strings::no_cue_numbered(text)),
                        Some(cue) if question.kind == Kind::MovePlayhead => {
                            self.playhead(key, Some(cue));
                        }
                        Some(cue) => self.choose_cue(key, cue),
                    }
                }
            }
            Kind::RenameList { list } => {
                if let Some(key) = doc {
                    let name = question.text.trim().to_owned();
                    let command = Command::RenameCueList { id: *list, name };
                    self.edit(key, command, None);
                }
            }
            Kind::DeleteList { list, cut, .. } => {
                // Nothing copied, nothing cut: the list stays.
                if let Some(key) = doc.filter(|key| !cut || self.copy_list(ctx, *key, *list)) {
                    let command = Command::RemoveCueList { id: *list };
                    self.edit(key, command, None);
                }
            }
            Kind::DeleteForGood { cues, window } => {
                let store = doc.and_then(|key| self.doc(key)).map(|d| &d.store);
                let alive = |id: &CueId| store.is_some_and(|s| s.cue(*id).is_some());
                let cues: Vec<CueId> = cues.iter().copied().filter(alive).collect();
                match (doc, *window) {
                    (Some(key), Some(id)) => self.in_list_window(ctx, key, id, |app, _, key| {
                        app.delete_cues(key, &cues);
                    }),
                    (Some(key), None) => self.delete_cues(key, &cues),
                    (None, _) => {}
                }
            }
            Kind::QlabNotes(_) => {}
            Kind::PasteProperties {
                source,
                targets,
                ticked,
                default,
                ..
            } => {
                self.prefs.set_paste_default(*default);
                self.prefs.set_paste_previous(ticked);
                let command = doc.and_then(|key| {
                    let doc_ref = self.doc(key)?;
                    let selected: Vec<_> = targets
                        .iter()
                        .filter_map(|id| doc_ref.store.cue(*id))
                        .collect();
                    Some((
                        key,
                        paste::command(&doc_ref.store, ticked, source, &selected)?,
                    ))
                });
                if let Some((key, command)) = command {
                    self.edit(key, command, None);
                }
            }
        }
        if again.is_some() || stay {
            question.problem = again;
            self.questions.push_front((doc, question));
            ctx.request_repaint();
        }
    }
}
