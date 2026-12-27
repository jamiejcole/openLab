// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration (NET-06), as the macOS app's page: whether other computers may join this show,
//! off until ticked; what to type on one that joins, the addresses and a code good for one
//! computer; and every computer that has joined a show of this one, with what it may do and a
//! button that forgets it. The list and the switch are this computer's, never the show's, so the
//! page works in Show Mode too: letting someone go must not wait. It is drawn from what the
//! engine last said, with what was asked since over it (`Asked`), and nothing here ever comes up
//! by itself.

use std::time::Duration;

use eframe::egui::{
    Align, FontId, Layout, Rect, Role, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{CollaborationState, ErrorCode, GuestEntry, Request};
use openlab_core::{CollabRights, RightsChange};

use super::Form;
use crate::strings::{self, collab as words};
use crate::ui::ask_strip;
use crate::ui::controls::{self, Button, Size, Tick};
use crate::ui::remote_strip::REFUSAL_LEAST;
use crate::ui::theme::{Look, fixed, semibold};
use crate::ui::window::{Do, View};

const GAP: f32 = 12.0;
const LABEL_GAP: f32 = 10.0;
const ROW_GAP: f32 = 8.0;
const CODE_FONT: f32 = 20.0;
/// The list: its inset, its rows, and its columns with the gap between them, the name's at its
/// least and the address's at its most.
const INSET: f32 = 8.0;
const LINE: f32 = 26.0;
const HEADER: f32 = 18.0;
const COLUMNS: [f32; 6] = [170.0, 150.0, 46.0, 46.0, 56.0, 76.0];
const COLUMN_GAP: f32 = 10.0;
const LIST_LEAST: f32 = 180.0;

/// What each click on a box asked for, until the engine refuses it or has been read again after doing
/// it. An answer can come before the news of the change, and older news after a click: a box drawn
/// from that would go back. The reading is always answered or fails with the link, so nothing stays
/// here. For show alone: nothing is sent from it.
#[derive(Default)]
pub(super) struct Asked {
    count: u64,
    /// The clicks by their numbers, oldest first: the last on each box above the computers, and
    /// every one on a computer's rights, as each changes some of them.
    open: Vec<(u64, Request)>,
}

impl Asked {
    /// `None`: a request that no box shows.
    fn note(&mut self, request: &Request) -> Option<u64> {
        match request {
            Request::SetSharing { .. } => {
                self.open
                    .retain(|(_, r)| !matches!(r, Request::SetSharing { .. }));
            }
            Request::SetAskFirst { .. } => {
                self.open
                    .retain(|(_, r)| !matches!(r, Request::SetAskFirst { .. }));
            }
            Request::SetGuestRights { .. } => {}
            _ => return None,
        }
        self.count += 1;
        self.open.push((self.count, request.clone()));
        Some(self.count)
    }

    /// Whether the click is shown still: a later one can have taken its place.
    fn shows(&self, click: u64) -> bool {
        self.open.iter().any(|(n, _)| *n == click)
    }

    fn done(&mut self, click: u64) {
        self.open.retain(|(n, _)| *n != click);
    }

    fn sharing(&self) -> Option<bool> {
        self.open.iter().find_map(|(_, r)| match r {
            Request::SetSharing { on } => Some(*on),
            _ => None,
        })
    }

    fn ask_first(&self) -> Option<bool> {
        self.open.iter().find_map(|(_, r)| match r {
            Request::SetAskFirst { on } => Some(*on),
            _ => None,
        })
    }

    /// The rights of `guest` as its boxes show them.
    fn rights(&self, guest: &GuestEntry) -> CollabRights {
        let changes = self.open.iter().filter_map(|(_, r)| match r {
            Request::SetGuestRights { key, rights } if *key == guest.key => Some(rights),
            _ => None,
        });
        changes.fold(guest.rights, |rights, change| change.of(rights))
    }
}

/// Why a click was refused. A later one that is accepted ends it, but never before it could be read.
pub(super) struct Refused {
    text: String,
    /// When it was first drawn.
    since: Option<f64>,
    over: bool,
}

impl super::State {
    fn refused(&mut self, text: String) {
        self.collab_refused = Some(Refused {
            text: text.clone(),
            since: None,
            over: false,
        });
        self.say(text);
    }

    /// Takes away a refusal that is over and was read. How long it stays yet, if it is over.
    fn end_refusal(&mut self, now: f64) -> Option<f64> {
        let shown = self.problem.as_ref();
        let refused = (self.collab_refused.as_mut()).filter(|r| shown == Some(&r.text))?;
        let left = REFUSAL_LEAST - (now - *refused.since.get_or_insert(now));
        if !refused.over {
            return None;
        }
        if left <= 0.0 {
            self.collab_refused = None;
            self.problem = None;
        }
        Some(left.max(0.0))
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    if let Some(left) = view.win.settings.end_refusal(view.now) {
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(left));
    }
    let look = view.look;
    let state = view.doc.store.collaboration.clone();
    let known = view.win.settings.collab_unavailable.is_none();
    let width = ui.available_width();
    let page = ui.max_rect();
    let mut form = Form::new(ui);
    let sharing = state.as_ref().is_some_and(|s| s.sharing);

    let height = Size::Regular.height();
    let mut cell = form.cell(ui, 0.0, width, height);
    let mut on = view.win.settings.collab_asked.sharing().unwrap_or(sharing);
    cell.add_enabled_ui(known && state.is_some(), |ui| {
        if controls::checkbox(ui, &mut on, words::SHARE).clicked() {
            ask(view, Request::SetSharing { on });
        }
    });
    form.y += height + GAP;
    let small = controls::font(Size::Small);
    // The note speaks of the show computer as this one: not in a joined show's window.
    if !view.doc.is_remote() {
        let note = words::SHARE_NOTE;
        form.y += form.words(ui, 0.0, width, note, small.clone(), look.label_dim) + GAP;
    }

    let mut ask_first = (view.win.settings.collab_asked.ask_first())
        .unwrap_or_else(|| state.as_ref().is_none_or(|s| s.ask_first));
    let mut cell = form.cell(ui, 0.0, width, height);
    cell.add_enabled_ui(known && state.is_some(), |ui| {
        if controls::checkbox(ui, &mut ask_first, words::ASK_FIRST).clicked() {
            ask(view, Request::SetAskFirst { on: ask_first });
        }
    });
    form.y += height + LABEL_GAP;
    let note = words::ASK_NOTE;
    form.y += form.words(ui, 0.0, width, note, small.clone(), look.label_dim) + GAP;

    if let Some(state) = state.as_ref().filter(|s| s.sharing) {
        what_to_type(ui, view, &mut form, state, width);
    }
    let refused = state
        .as_ref()
        .filter(|s| s.sharing)
        .and_then(|s| s.error.as_deref());
    let problem =
        (view.win.settings.collab_unavailable.clone()).or_else(|| refused.map(words::problem));
    if let Some(text) = problem {
        form.y += form.words(ui, 0.0, width, &text, small, look.red) + GAP;
    }

    // Here too: the page with the code is over the show's window.
    if ask_strip::is_shown(view) {
        let area = form.cell(ui, 0.0, width, ask_strip::HEIGHT).max_rect();
        let mut strip = own(ui, area, "who asks to join");
        ask_strip::show(&mut strip, view);
        form.y += ask_strip::HEIGHT + GAP;
    }

    let heading = semibold(13.0);
    form.y += form.words(ui, 0.0, width, words::COMPUTERS, heading, look.label) + ROW_GAP;
    let top = page.top() + form.y;
    let bottom = ui.clip_rect().bottom().max(top + LIST_LEAST);
    let list = Rect::from_min_max(pos2(page.left(), top), pos2(page.left() + width, bottom));
    super::list_border(ui, list);
    let guests = state.map(|s| s.guests).unwrap_or_default();
    let mut inner = own(ui, list.shrink(1.0), "computers");
    ScrollArea::vertical()
        .id_salt("computers that joined")
        .auto_shrink(false)
        .show(&mut inner, |ui| table(ui, view, &look, &guests));
    form.y = bottom - page.top();
    form.right = width;
    form.end(ui);
}

/// The address and the code to type on a computer that joins, from the page's left edge as its
/// other rows. With no code its row is empty for the moment in which one is replaced by the next,
/// and gives its place to the problem when there is one.
fn what_to_type(
    ui: &mut Ui,
    view: &View<'_>,
    form: &mut Form,
    state: &CollaborationState,
    width: f32,
) {
    let look = view.look;
    let regular = controls::font(Size::Regular);
    let titles = [words::PAGE_ADDRESS, words::PAGE_CODE]
        .map(|t| controls::text_width(ui, t, Size::Regular).ceil() + 1.0);
    let x = titles[0].max(titles[1]) + LABEL_GAP;
    let title = words::PAGE_ADDRESS;
    form.words(ui, 0.0, titles[0], title, regular.clone(), look.label);
    let addresses = state.addresses.join("   ");
    form.y += form.words(ui, x, width - x, &addresses, regular.clone(), look.label) + ROW_GAP;
    // One width for every character, so a code read across a room is not misread.
    let font = fixed(CODE_FONT);
    let line = controls::label_line(&font);
    let top = form.y;
    let Some(code) = state.code.as_ref().map(|c| words::code(&c.code)) else {
        if state.error.is_none() {
            form.y = top + line + GAP;
        }
        return;
    };
    let code_width = text_width(ui, &code, &font);
    form.words(ui, x, code_width + 1.0, &code, font, look.label);
    form.y = top + line - controls::label_line(&regular) - 2.0;
    let title = words::PAGE_CODE;
    form.words(ui, 0.0, titles[1], title, regular, look.label);
    if let Some(ends) = view.win.code_ends {
        let left = (ends - view.now).max(0.0).ceil();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let said = words::code_time(left as u64);
        let at = x + code_width + GAP;
        let room = (width - at).max(0.0);
        let small = controls::font(Size::Small);
        form.words(ui, at, room, &said, small, look.label_dim);
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    form.y = top + line + GAP;
}

/// A part of the page with a name of its own. A part is otherwise known by how many were drawn
/// before it, and these come and go by themselves: the code's time goes while the code is being
/// replaced, which would lose a click under way, and a computer that joins moves the rows, which
/// would give the one pressed on to another.
fn own(ui: &mut Ui, rect: Rect, name: impl std::hash::Hash + std::fmt::Debug) -> Ui {
    let id = ui.scope_id().with(name);
    let builder = UiBuilder::new().scope_id(id).max_rect(rect);
    let mut child = ui.new_child(builder.layout(Layout::top_down(Align::Min)));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}

fn text_width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    let ink = eframe::egui::Color32::WHITE;
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), ink);
    galley.size().x.ceil()
}

fn table(ui: &mut Ui, view: &mut View<'_>, look: &Look, guests: &[GuestEntry]) {
    let room = ui.max_rect().shrink(INSET - 1.0);
    let mut x = room.left();
    // The addresses take what they need, and the names the room the other columns leave: a long
    // one is cut only when it is used up.
    let places = guests.iter().map(|g| place(g).to_owned());
    let place_width = places
        .map(|p| text_width(ui, &p, &controls::font(Size::Regular)))
        .fold(text_width(ui, words::COL_PLACE, &semibold(12.0)), f32::max);
    let mut widths = COLUMNS;
    widths[1] = widths[1].min(place_width + 1.0);
    let [name, rest @ ..] = widths;
    #[allow(clippy::cast_precision_loss)]
    let others = rest.iter().sum::<f32>() + COLUMN_GAP * rest.len() as f32;
    widths[0] = name.max((room.width() - others).floor());
    let columns = widths.map(|w| {
        let at = x;
        x += w + COLUMN_GAP;
        (at, w)
    });
    let cell = |column: usize, y: f32, height: f32| {
        let (at, w) = columns.get(column).copied().unwrap_or_default();
        Rect::from_min_size(pos2(at, y), vec2(w, height))
    };
    let titles = [
        words::COL_NAME,
        words::COL_PLACE,
        words::VIEW,
        words::EDIT,
        words::CONTROL,
    ];
    for (i, title) in titles.into_iter().enumerate() {
        let rect = cell(i, room.top(), HEADER);
        let font = semibold(12.0);
        // The rights stand over their boxes.
        let at = if i < 2 {
            rect.left()
        } else {
            rect.center().x - text_width(ui, title, &font) / 2.0
        };
        words_in(ui, rect.with_min_x(at), title, title, font, look.label);
    }
    let mut y = room.top() + HEADER + 4.0;
    if guests.is_empty() {
        let rect = Rect::from_min_size(pos2(room.left(), y), vec2(room.width(), LINE));
        let font = controls::font(Size::Regular);
        words_in(ui, rect, words::NOBODY, words::NOBODY, font, look.label_dim);
    }
    for guest in guests {
        let font = controls::font(Size::Regular);
        words_in(
            ui,
            cell(0, y, LINE),
            &guest.name,
            &guest.name,
            font.clone(),
            look.label,
        );
        let place = place(guest);
        let ink = if guest.address.is_some() {
            look.label
        } else {
            look.label_dim
        };
        words_in(ui, cell(1, y, LINE), place, place, font, ink);
        let now = view.win.settings.collab_asked.rights(guest);
        let boxes = [
            (words::VIEW, words::VIEW_TIP, now.view),
            (words::EDIT, words::EDIT_TIP, now.edit),
            (words::CONTROL, words::CONTROL_TIP, now.control),
        ];
        for (i, (title, tip, on)) in boxes.into_iter().enumerate() {
            let side = Size::Regular.mark();
            let rect = Rect::from_center_size(cell(i + 2, y, LINE).center(), vec2(side, side));
            let mut ui = own(ui, rect, (&guest.key, i));
            let tick = if on { Tick::On } else { Tick::Off };
            let response = controls::check(&mut ui, tick, "", Size::Regular).on_hover_text(tip);
            let name = words::of_computer(title, &guest.name);
            response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, &name));
            if response.clicked() {
                let key = guest.key.clone();
                let rights = clicked(now.view, i, !on);
                ask(view, Request::SetGuestRights { key, rights });
            }
        }
        let button = Button::new(words::FORGET).size(Size::Small);
        let fit = button.fitting(ui);
        let at = cell(5, y, LINE);
        let rect = Rect::from_min_size(pos2(at.left(), at.center().y - fit.y / 2.0), fit);
        let mut ui = own(ui, rect, (&guest.key, "forget"));
        let response = button.show(&mut ui).on_hover_text(words::FORGET_TIP);
        let name = words::of_computer(words::FORGET, &guest.name);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
        if response.clicked() {
            let key = guest.key.clone();
            ask(view, Request::ForgetGuest { key });
        }
        y += LINE;
    }
    ui.allocate_rect(
        Rect::from_min_max(room.min, pos2(room.right(), y + INSET)),
        Sense::hover(),
    );
}

/// Where a computer is joined from, or that it is not.
fn place(guest: &GuestEntry) -> &str {
    guest.address.as_deref().unwrap_or(words::AWAY)
}

/// What a click on one box (View, Edit, Control by its place) changes, that box's right alone but for
/// what the rule asks: Edit and Control given to a computer whose `view` box is off tick that one
/// too, and without View nothing is left.
fn clicked(view: bool, which: usize, on: bool) -> RightsChange {
    let mut change = RightsChange::default();
    match which {
        0 if !on => return CollabRights::NONE.into(),
        0 => change.view = Some(true),
        1 => change.edit = Some(on),
        _ => change.control = Some(on),
    }
    if on && !view {
        change.view = Some(true);
    }
    change
}

/// Words in a cell, cut at its end; `said` is what a screen reader says.
fn words_in(ui: &Ui, rect: Rect, text: &str, said: &str, font: FontId, ink: eframe::egui::Color32) {
    crate::ui::cue_list::clipped(ui.painter(), rect, 0.0, text, &font, ink);
    let id = ui
        .scope_id()
        .with(("cell", rect.min.x.to_bits(), rect.min.y.to_bits()));
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, said));
    if text != words::AWAY {
        response.on_hover_text(text);
    }
}

/// One change, shown at once; a refusal puts it back and is said at the window's foot.
fn ask(view: &mut View<'_>, request: Request) {
    let settings = &mut view.win.settings;
    let refusal = settings.collab_refused.as_ref().map(|r| &r.text);
    if settings.problem.as_ref() != refusal {
        settings.problem = None;
    }
    let click = view.win.settings.collab_asked.note(&request);
    view.out.push(Do::Ask(
        request,
        Box::new(move |app, key, answer| {
            let Some(window) = app.window_mut(key) else {
                return;
            };
            if let Err(why) = answer {
                window.settings.refused(words::guest_unchanged(&why));
                if let Some(click) = click {
                    window.settings.collab_asked.done(click);
                }
                return;
            }
            if let Some(refused) = &mut window.settings.collab_refused {
                refused.over = true;
            }
            let Some(click) = click.filter(|c| window.settings.collab_asked.shows(*c)) else {
                return;
            };
            // What is there after it: the client keeps the answer in the store.
            let call = app.client.request(key, Request::Collaboration);
            app.then(call, move |app, _| {
                if let Some(window) = app.window_mut(key) {
                    window.settings.collab_asked.done(click);
                }
            });
        }),
    ));
}

/// Asks the engine who may join, as the page opens; later changes come by themselves.
pub(super) fn read(view: &mut View<'_>) {
    view.out.push(Do::Ask(
        Request::Collaboration,
        Box::new(|app, key, answer| {
            if let Some(window) = app.window_mut(key) {
                window.settings.collab_unavailable = answer.err().map(|why| {
                    if why.code() == Some(ErrorCode::Unsupported) {
                        words::UNSUPPORTED.to_owned()
                    } else {
                        strings::failure(&why)
                    }
                });
            }
        }),
    ));
}
