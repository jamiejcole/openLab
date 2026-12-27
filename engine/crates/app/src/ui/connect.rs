// SPDX-License-Identifier: GPL-3.0-or-later

//! File > Connect to Show (NET-06), laid out as the macOS app's window: the shows other computers
//! announce on the network, the address of the one chosen or any other, the code it displays the
//! first time, and below them the computers joined before, which need no code. The engine looks
//! for shows only while this window asks. When that computer shares several shows it asks which. Why it
//! could not join is said in the window. It is a window of its own, not a dialog: nothing here
//! waits for an answer from another computer, or holds the keys of a show that runs beside it.

use eframe::egui::{
    self, Align, CentralPanel, Context, FontId, Frame, Key, Layout, Margin, RichText, Role,
    ScrollArea, Sense, Ui, ViewportCommand, ViewportId, WidgetInfo, vec2,
};
use openlab_core::CollabHost;
use openlab_core::protocol::{DocId, ErrorCode, Request, ResultData, SharedShow};
use openlab_core::{
    CollabAddress, CollabCode, CollabKey, FindState, FoundShow, ShowTag, WorkspaceId,
};

use super::actions::Action;
use super::controls::{self, Button, Size};
use super::keys::{self, Place, Press};
use super::questions::{self, Kind, Reply};
use super::stand_back::Asks;
use super::theme::{Look, semibold};
use super::{App, window_icon};
use crate::client::{Answer, Call, DocKey, Failure};
use crate::strings::{self, collab as words};

const SIZE: egui::Vec2 = vec2(460.0, 568.0);
const LEAST: egui::Vec2 = vec2(420.0, 548.0);
const LABELS: f32 = 72.0;
const GAP: f32 = 8.0;
const ROW: f32 = 36.0;
/// The list of shows found: two rows and half of a third in their frame, so that more are seen
/// to follow. It keeps this height, so that the fields under it never move.
const FOUND: f32 = 2.5 * ROW + 2.0;
/// How often the engine is asked what it has found, seconds.
const LOOK_EVERY: f64 = 1.0;
/// The least the list of computers keeps, and what stands under it.
const LIST_LEAST: f32 = 80.0;
const UNDER_LIST: f32 = 34.0;

/// What the window shows and what is typed in it.
#[derive(Default)]
pub struct State {
    pub open: bool,
    front: bool,
    pub address: String,
    pub code: String,
    focus: Option<Field>,
    /// The shows found on the network, how the search goes, and the one chosen by
    /// its tag and address, for as long as that is the address typed.
    pub found: Vec<FoundShow>,
    pub find: FindState,
    picked: Option<(ShowTag, String)>,
    /// When the engine is asked next, on the window's clock, and whether it still is.
    pub look_at: f64,
    looking: bool,
    /// The computers joined before, and the one selected.
    pub hosts: Vec<CollabHost>,
    selected: Option<CollabKey>,
    /// The computer to forget once the user has said so, as shows of its are open here: it, its
    /// name and how many.
    pub forgetting: Option<(CollabKey, String, usize)>,
    /// Those to forget as soon as their shows have been left.
    leaving: Vec<(CollabKey, Vec<DocKey>)>,
    /// The shows of a computer that shares several, and the one chosen.
    pub shows: Vec<SharedShow>,
    chosen: usize,
    /// What is said under the fields, and whether it is why something failed.
    pub message: Option<(String, bool)>,
    /// A computer is being asked.
    pub busy: bool,
    /// The asking under way.
    call: Option<Call>,
    /// Counts the asking and the closing: an answer to one asked before the window was closed is
    /// known as such.
    attempt: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Address,
    Code,
}

impl State {
    fn say(&mut self, text: String) {
        self.message = Some((text, true));
    }

    fn forget_typed(&mut self) {
        self.shows.clear();
        self.code.clear();
        self.message = None;
    }

    fn close(&mut self) {
        // An answer still on its way is for a window that is gone: it opens nothing.
        self.attempt += 1;
        self.open = false;
        self.busy = false;
        self.call = None;
        self.picked = None;
        self.take_found(Vec::new(), FindState::Looking);
        self.forgetting = None;
        self.forget_typed();
    }

    /// The show `key` could not be left: its computer is not forgotten after all.
    pub(super) fn keep_host(&mut self, key: DocKey) {
        self.leaving.retain(|(_, shows)| !shows.contains(&key));
    }

    /// What was found by now. The show chosen stays so for as long as it is at that address: at
    /// another it may be somebody else's. The address of one that is gone stays, as if typed.
    pub fn take_found(&mut self, found: Vec<FoundShow>, state: FindState) {
        (self.picked).take_if(|picked| !found.iter().any(|show| is_entry(show, picked)));
        self.found = found;
        self.find = state;
    }
}

/// What the window asks for.
enum Asked {
    Join {
        address: String,
        code: Option<CollabCode>,
        workspace: Option<WorkspaceId>,
        found: Option<ShowTag>,
    },
    /// Give up the one under way.
    GiveUp,
    /// Look at once.
    LookAgain,
    Forget(CollabKey, String),
    /// What the question whether to forget a computer was answered.
    Forgetting(Reply),
}

impl App {
    /// A show of this computer is in Show Mode: no window is brought up over it, not even one
    /// asked for.
    pub(super) fn connect_blocked(&self) -> bool {
        let mut docs = self.client.docs().iter();
        docs.any(|d| d.show_mode() && !d.is_remote())
    }

    pub(super) fn open_connect(&mut self) {
        self.connect.open = true;
        self.connect.front = true;
        self.connect.focus = Some(Field::Address);
        self.read_hosts();
    }

    /// Asks the engine what it has found, which also has it go on looking.
    fn look_for_shows(&mut self, ctx: &Context) {
        let now = ctx.input(|i| i.time);
        let state = &mut self.connect;
        // Whatever becomes of this look, another follows: nothing else may draw this window again.
        let left = if now < state.look_at {
            (state.look_at - now).min(LOOK_EVERY)
        } else {
            LOOK_EVERY
        };
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
        if now < state.look_at {
            return;
        }
        if !self.client.is_connected() {
            state.take_found(Vec::new(), FindState::Looking);
            return;
        }
        // One at a time, however slow the engine is.
        if std::mem::replace(&mut state.looking, true) {
            return;
        }
        state.look_at = now + LOOK_EVERY;
        self.look_now(false);
    }

    /// `again`: the user wants the network asked at once.
    fn look_now(&mut self, again: bool) {
        let call = self.client.app_request(Request::FindShows { again });
        self.then(call, |app, answer| {
            app.connect.looking = false;
            if !app.connect.open {
                return;
            }
            match answer.map(|body| body.data) {
                Ok(Some(ResultData::FoundShows { shows, state })) => {
                    app.connect.take_found(shows, state);
                }
                // An engine that cannot search.
                _ => app.connect.take_found(Vec::new(), FindState::Unavailable),
            }
        });
    }

    fn read_hosts(&mut self) {
        let call = self.client.app_request(Request::ListHosts);
        self.then(call, |app, answer| {
            if let Ok(Some(ResultData::Hosts { hosts })) = answer.map(|b| b.data) {
                app.connect.hosts = hosts;
            }
        });
    }

    /// Draws the window while it is open, and carries out what was asked for in it.
    pub(super) fn connect_window(&mut self, ctx: &Context) {
        if !self.connect.open {
            return;
        }
        self.look_for_shows(ctx);
        let id = ViewportId::from_hash_of("connect to show");
        let builder = window_icon::builder()
            .with_title(words::CONNECT_TITLE)
            .with_inner_size(SIZE)
            .with_min_inner_size(LEAST);
        let ready = self.client.is_connected();
        let front = std::mem::take(&mut self.connect.front);
        let state = &mut self.connect;
        let (asked, presses, close) = ctx.show_viewport_immediate(id, builder, |ui, _| {
            // Drawn inside another window, it shares that one's input, which takes the keys.
            let presses = if ui.ctx().embed_viewports() {
                Vec::new()
            } else {
                let typing = ui.ctx().text_edit_focused();
                let place = Place {
                    typing,
                    ..Place::default()
                };
                keys::take(ui.ctx(), None, place)
            };
            let look = Look::from(ui);
            let frame = Frame::new()
                .fill(look.window)
                .inner_margin(Margin::symmetric(20, 16));
            let (asked, close) = CentralPanel::default()
                .frame(frame)
                .show(ui, |ui| {
                    let Some((_, name, shows)) = state.forgetting.clone() else {
                        return contents(ui, &look, state, ready);
                    };
                    ui.disable();
                    let _ = contents(ui, &look, state, ready);
                    let kind = Kind::ForgetHost { name, shows };
                    let over = ui.ctx().content_rect();
                    let answer = questions::sheet(ui.ctx(), Asks::ForgetHost, over, &kind);
                    (answer.map(Asked::Forgetting), false)
                })
                .inner;
            let gone = !ui.ctx().embed_viewports() && ui.input(|i| i.viewport().close_requested());
            (asked, presses, close || gone)
        });
        if front {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        let mut close = close;
        for press in presses {
            match press {
                Press::Act(Action::Close) => close = true,
                Press::Act(action) => self.act(ctx, None, action),
                _ => {}
            }
        }
        if close {
            self.give_up_joining();
            self.connect.close();
            return;
        }
        match asked {
            Some(Asked::Join {
                address,
                code,
                workspace,
                found,
            }) => self.join(address, code, workspace, found),
            Some(Asked::GiveUp) => self.give_up_joining(),
            Some(Asked::LookAgain) => self.look_now(true),
            Some(Asked::Forget(key, name)) => match self.shows_of(&key).len() {
                0 => self.forget_host(key),
                shows => self.connect.forgetting = Some((key, name, shows)),
            },
            Some(Asked::Forgetting(answer)) => {
                let asked = self.connect.forgetting.take();
                if let Some((key, ..)) = asked.filter(|_| answer == Reply::Yes) {
                    let shows = self.shows_of(&key);
                    for show in &shows {
                        self.leave_remote(*show);
                    }
                    self.connect.leaving.push((key, shows));
                    ctx.request_repaint();
                }
            }
            None => {}
        }
    }

    /// The shows of the computer `key` open here, told by its key: a name can be another's too.
    fn shows_of(&self, key: &CollabKey) -> Vec<DocKey> {
        let docs = self.client.docs().iter();
        docs.filter(|d| d.store.remote.as_ref().is_some_and(|r| r.key == *key))
            .map(|d| d.key)
            .collect()
    }

    /// Forgets the computers whose shows have been left by now.
    pub(super) fn forget_left(&mut self) {
        let leaving = std::mem::take(&mut self.connect.leaving);
        let (still, left): (Vec<_>, Vec<_>) = (leaving.into_iter())
            .partition(|(_, shows)| shows.iter().any(|key| self.doc(*key).is_some()));
        self.connect.leaving = still;
        for (key, _) in left {
            self.forget_host(key);
        }
    }

    fn forget_host(&mut self, key: CollabKey) {
        let call = self.client.app_request(Request::ForgetHost { key });
        self.then(call, |app, answer| {
            if let Err(failure) = answer {
                app.connect.say(strings::failure(&failure));
            }
            app.read_hosts();
        });
    }

    /// The engine stops asking, and the show computer's operator is asked no more. The answer
    /// to the join says so.
    fn give_up_joining(&mut self) {
        if let Some(join) = self.connect.call.take().and_then(|call| call.id()) {
            let _ = self.client.app_request(Request::CancelJoin { join });
        }
    }

    fn join(
        &mut self,
        address: String,
        code: Option<CollabCode>,
        workspace: Option<WorkspaceId>,
        found: Option<ShowTag>,
    ) {
        self.connect.busy = true;
        self.connect.attempt += 1;
        let mine = self.connect.attempt;
        self.connect.message = Some((words::connecting(&address), false));
        let asked = address.clone();
        let call = self.client.app_request(Request::JoinShow {
            address,
            code,
            workspace,
            found,
        });
        self.connect.call = Some(call.clone());
        self.then(call, move |app, answer| {
            let wanted = app.connect.attempt == mine;
            app.join_answered(answer, wanted, &asked);
        });
    }

    fn join_answered(&mut self, answer: Answer, wanted: bool, address: &str) {
        let data = match answer {
            Ok(body) => body.data,
            Err(failure) if wanted => {
                self.connect.busy = false;
                self.connect.call = None;
                if failure.code() == Some(ErrorCode::Cancelled) {
                    self.connect.message = None;
                    return;
                }
                self.connect.say(reason(&failure, address));
                // The code is what is wrong or missing: the caret goes there.
                if matches!(
                    failure.code(),
                    Some(
                        ErrorCode::WrongCode
                            | ErrorCode::CodeNeeded
                            | ErrorCode::HostChanged
                            | ErrorCode::NotLetIn
                            | ErrorCode::NobodyAnswered
                    )
                ) {
                    self.connect.focus = Some(Field::Code);
                }
                return;
            }
            Err(_) => return,
        };
        match data {
            // Joined after the operator gave up on it: it is left again.
            Some(ResultData::Opened { doc }) if !wanted => self.unwanted.push(doc),
            Some(ResultData::Opened { .. }) => self.connect.close(),
            Some(ResultData::SharedShows { shows }) if wanted => {
                let state = &mut self.connect;
                state.busy = false;
                state.call = None;
                state.shows = shows;
                state.chosen = 0;
                state.code.clear();
                state.message = Some((words::SEVERAL.to_owned(), false));
                self.read_hosts();
            }
            _ if wanted => {
                self.connect.busy = false;
                self.connect.call = None;
            }
            _ => {}
        }
    }

    /// Leaves the shows whose joining was given up on, as soon as they are here.
    pub(super) fn leave_unwanted(&mut self) {
        for id in std::mem::take(&mut self.unwanted) {
            match self.client.docs().iter().find(|d| d.id == id) {
                Some(doc) => {
                    let key = doc.key;
                    self.client.close(key, true);
                }
                None if self.client.lists(id) => self.unwanted.push(id),
                None => {}
            }
        }
    }

    pub(super) fn is_unwanted(&self, id: DocId) -> bool {
        self.unwanted.contains(&id)
    }
}

fn reason(failure: &Failure, address: &str) -> String {
    match failure {
        Failure::Engine(body) => words::join_refused(body, address),
        _ => None,
    }
    .unwrap_or_else(|| strings::failure(failure))
}

/// Draws the window's inside: what was asked for, and whether Close was pressed.
fn contents(ui: &mut Ui, look: &Look, state: &mut State, ready: bool) -> (Option<Asked>, bool) {
    let mut asked = None;
    let mut close = false;
    let small = FontId::proportional(11.0);
    let width = ui.available_width();
    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    ui.label(RichText::new(words::LEAD).font(small).color(look.label_dim));
    ui.add_space(4.0);
    let free = !state.busy && state.forgetting.is_none();
    ui.horizontal(|ui| {
        heading(ui, look, words::FOUND);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let again = Button::new(words::LOOK_AGAIN).size(Size::Small);
            if ui
                .add_enabled_ui(ready, |ui| again.show(ui))
                .inner
                .clicked()
            {
                asked = Some(Asked::LookAgain);
            }
        });
    });
    if let Some(join) = found(ui, look, state, free) {
        asked = Some(join);
    }
    ui.add_space(4.0);
    let before = state.address.clone();
    let row = |ui: &mut Ui, label: &str, add: &mut dyn FnMut(&mut Ui, f32)| {
        ui.horizontal(|ui| {
            let right = Layout::right_to_left(Align::Center);
            let size = vec2(LABELS, Size::Regular.field_height());
            ui.allocate_ui_with_layout(size, right, |ui| {
                ui.set_min_size(size);
                ui.label(RichText::new(label).color(look.label));
            });
            ui.add_enabled_ui(free, |ui| add(ui, width - LABELS - GAP));
        });
    };
    let mut enter = ui.input(|i| i.key_pressed(Key::Enter));
    let focus = state.focus.take();
    let mut typed = false;
    row(ui, words::ADDRESS, &mut |ui, w| {
        let (name, hint) = (words::ADDRESS, words::ADDRESS_HINT);
        let field = controls::field(ui, &mut state.address, w, Size::Regular, name, hint);
        typed |= field.changed();
        if focus == Some(Field::Address) {
            field.request_focus();
        }
    });
    row(ui, words::CODE, &mut |ui, w| {
        let (name, hint) = (words::CODE, words::CODE_HINT);
        let field = controls::field(ui, &mut state.code, w, Size::Regular, name, hint);
        typed |= field.changed();
        if focus == Some(Field::Code) {
            field.request_focus();
        }
    });
    if typed {
        state.message = None;
    }
    // Another address is another computer: its shows are not the ones listed.
    if state.address != before {
        state.shows.clear();
        state.picked = None;
    }
    // The place of the menu is kept while it is not there: nothing under the fields moves as it
    // comes.
    if state.shows.is_empty() {
        ui.allocate_space(vec2(width, Size::Regular.field_height()));
    } else {
        row(ui, words::SHOW, &mut |ui, w| {
            let now = state.shows.get(state.chosen).map_or("", |s| &s.name);
            let mut chosen = state.chosen;
            controls::popup(ui, now, Some(w), Size::Regular, false, |ui| {
                for (i, show) in state.shows.iter().enumerate() {
                    if controls::menu_choice(ui, i == state.chosen, show.name.as_str()).clicked() {
                        chosen = i;
                    }
                }
            });
            state.chosen = chosen;
        });
    }
    if let Some(host) = state.call.as_ref().and_then(Call::waits_for) {
        state.message = Some((words::waiting(&host), false));
    }
    if let Some((text, failed)) = &state.message {
        let ink = if *failed { look.red } else { look.label };
        ui.label(RichText::new(text).size(12.0).color(ink));
    }
    ui.horizontal(|ui| {
        if state.busy {
            controls::spinner(ui, words::CONNECT, true);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let name = if state.shows.is_empty() {
                words::CONNECT
            } else {
                words::OPEN
            };
            let on = ready && free && !state.address.trim().is_empty();
            enter &= on;
            if state.busy {
                if Button::new(words::GIVE_UP).show(ui).clicked() {
                    asked = Some(Asked::GiveUp);
                }
            } else {
                let go =
                    ui.add_enabled_ui(on, |ui| Button::new(name).default_button(true).show(ui));
                if go.inner.clicked() || enter {
                    asked = join_typed(state);
                }
            }
            close = Button::new(words::CLOSE).show(ui).clicked();
        });
    });
    ui.add_space(4.0);
    heading(ui, look, words::RECENT);
    let height = (ui.available_height() - UNDER_LIST).max(LIST_LEAST);
    let (list, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    super::status::bezel(ui.painter(), list, look);
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(1.0)));
    if !free {
        inside.disable();
    }
    if let Some(join) = recents(&mut inside, look, state) {
        asked = Some(join);
    }
    let selected = (state.hosts.iter())
        .find(|h| Some(&h.key) == state.selected.as_ref())
        .map(|h| (h.key.clone(), h.name.clone()));
    let on = free && selected.is_some();
    let forget = Button::new(words::FORGET_HOST).size(Size::Small);
    if ui.add_enabled_ui(on, |ui| forget.show(ui)).inner.clicked() {
        asked = selected.map(|(key, name)| Asked::Forget(key, name));
    }
    (asked, close)
}

/// The join that the fields ask for, or why they cannot be right.
fn join_typed(state: &mut State) -> Option<Asked> {
    let address = state.address.trim().to_owned();
    let chosen = state.shows.get(state.chosen).map(|s| s.workspace_id);
    // The code is used up once that computer has answered with its shows: this one is known there
    // then.
    let typed = state.code.trim();
    let code = CollabCode::parse(typed);
    let wrong = chosen.is_none() && !typed.is_empty() && code.is_none();
    if wrong || CollabAddress::parse(&address).is_none() {
        let refusal = openlab_core::protocol::ErrorBody::new(ErrorCode::BadRequest, String::new());
        state.say(reason(&Failure::Engine(refusal), &address));
        return None;
    }
    Some(Asked::Join {
        address,
        code: code.filter(|_| chosen.is_none()),
        workspace: chosen,
        found: (state.picked.clone().filter(|_| chosen.is_none())).map(|(tag, _)| tag),
    })
}

fn heading(ui: &mut Ui, look: &Look, text: &str) {
    let text = RichText::new(text).font(semibold(12.0));
    ui.label(text.color(look.label_dim));
}

fn is_entry(show: &FoundShow, (tag, address): &(ShowTag, String)) -> bool {
    show.tag == *tag && show.address == *address
}

/// The shows found on the network: a click chooses one, a double click joins it when no code is
/// missing. With none, how the search goes.
fn found(ui: &mut Ui, look: &Look, state: &mut State, free: bool) -> Option<Asked> {
    let size = vec2(ui.available_width(), FOUND);
    let (list, _) = ui.allocate_exact_size(size, Sense::hover());
    super::status::bezel(ui.painter(), list, look);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(1.0)));
    if !free {
        ui.disable();
    }
    if state.found.is_empty() {
        let size = match state.find {
            FindState::NothingFound => 11.0,
            _ => 13.0,
        };
        let text = words::finding(state.find).to_owned();
        let room = list.shrink2(vec2(12.0, 4.0));
        let font = FontId::proportional(size);
        let lines = ui
            .painter()
            .layout(text, font, look.label_dim, room.width());
        ui.put(
            egui::Rect::from_center_size(room.center(), lines.size()),
            egui::Label::new(lines),
        );
        return None;
    }
    let mut chosen = None;
    ScrollArea::vertical()
        .id_salt("shows found")
        .auto_shrink(false)
        .show(&mut ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for show in &state.found {
                let on = state.picked.as_ref().is_some_and(|p| is_entry(show, p));
                let row = Row {
                    // Its show's own, so that a click under way stays on it as others come and go.
                    id: ui.scope_id().with((&show.tag, &show.address)),
                    title: &show.name,
                    detail: &words::found_detail(show),
                    note: words::found_note(show),
                    spoken: &words::found_spoken(show),
                };
                let response = row.show(ui, look, on);
                if response.clicked() {
                    chosen = Some((show.clone(), response.double_clicked()));
                }
            }
        });
    let (show, double) = chosen?;
    state.shows.clear();
    state.message = None;
    state.selected = None;
    state.address.clone_from(&show.address);
    state.picked = Some((show.tag, show.address));
    if show.known {
        state.code.clear();
    } else {
        state.focus = Some(Field::Code);
    }
    let ready = show.known || !state.code.trim().is_empty();
    (double && ready).then(|| join_typed(state)).flatten()
}

/// A row of either list: a title over a line about it, with a short note at that line's end.
struct Row<'a> {
    id: egui::Id,
    title: &'a str,
    detail: &'a str,
    note: Option<&'a str>,
    spoken: &'a str,
}

impl Row<'_> {
    fn show(&self, ui: &mut Ui, look: &Look, on: bool) -> egui::Response {
        let size = vec2(ui.available_width(), ROW);
        let (_, rect) = ui.allocate_space(size);
        let response = ui.interact(rect, self.id, Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| WidgetInfo::selected(Role::ListItem, enabled, on, self.spoken));
        let (main, sub) = if on {
            ui.painter().rect_filled(rect, 0, look.selection);
            (look.on_selection, look.on_selection)
        } else {
            (look.label, look.label_dim)
        };
        let cell = rect.shrink2(vec2(8.0, 3.0));
        let (top, mut bottom) = cell.split_top_bottom_at_y(cell.top() + 17.0);
        let painter = ui.painter();
        super::cue_list::clipped(painter, top, 0.0, self.title, &semibold(13.0), main);
        let small = FontId::proportional(11.0);
        if let Some(note) = self.note {
            let note = painter.layout_no_wrap(note.to_owned(), small.clone(), sub);
            let at = egui::pos2(
                bottom.right() - note.size().x,
                bottom.center().y - note.size().y / 2.0,
            );
            bottom.set_right(at.x - GAP);
            painter.galley(at, note, sub);
        }
        super::cue_list::clipped(painter, bottom, 0.0, self.detail, &small, sub);
        response
    }
}

/// The computers joined before: a click selects one, a double click joins it again.
fn recents(ui: &mut Ui, look: &Look, state: &mut State) -> Option<Asked> {
    if state.hosts.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new(words::RECENT_NONE).color(look.label_dim));
        });
        return None;
    }
    let mut asked = None;
    ScrollArea::vertical()
        .id_salt("computers joined")
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for host in &state.hosts {
                let on = state.selected.as_ref() == Some(&host.key);
                let row = Row {
                    id: ui.scope_id().with(&host.key),
                    title: &host.name,
                    detail: &host.address,
                    note: None,
                    spoken: &host.name,
                };
                let response = row.show(ui, look, on);
                if response.clicked() {
                    state.selected = Some(host.key.clone());
                }
                if response.double_clicked() {
                    state.shows.clear();
                    state.code.clear();
                    state.address.clone_from(&host.address);
                    state.picked = None;
                    asked = Some(Asked::Join {
                        address: host.address.clone(),
                        code: None,
                        workspace: None,
                        found: None,
                    });
                }
            }
        });
    asked
}
