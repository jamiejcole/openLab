// SPDX-License-Identifier: GPL-3.0-or-later

//! What is said of a newer openLab ([`crate::updates`]), as the macOS app says it: by itself a strip
//! over the footer, or at the launcher's foot; asked for in the Help menu, a card over the window.
//! Neither is a dialog: they take no key, Space goes on being GO, and nothing waits for them. While
//! a show is on there is none.

use std::time::Duration;

use eframe::egui::{Align2, Context, Id, Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2};

use super::controls;
use super::theme::{Look, semibold};
use super::{App, alarm, ask_strip};
use crate::client::DocKey;
use crate::strings::{self, updates as words};
use crate::updates::Says;

pub const HEIGHT: f32 = ask_strip::HEIGHT;
const FONT: f32 = 12.0;

/// What a button of the strip does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    OpenPage,
    LeaveOut,
    NotNow,
}

/// What a window shows of it.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    /// The newer version, while the notice names one.
    pub version: Option<String>,
    /// Since when the strip shows it here, seconds.
    pub since: Option<f64>,
    /// A show is on: nothing may be asked.
    pub show_on: bool,
}

/// Draws the strip in `ui`'s area; the button pressed.
pub fn strip(ui: &mut Ui, look: &Look, seen: &mut Seen) -> Option<Choice> {
    let version = seen.version.clone()?;
    let row = ask_strip::ground(ui, look);
    let now = ui.input(|i| i.time);
    // A press meant for what was there before it came chooses nothing.
    let left = *seen.since.get_or_insert(now) + ask_strip::SETTLES - now;
    if left > 0.0 {
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(left + 0.01));
    }
    let mut chosen = None;
    let mut x = row.right();
    for (title, choice) in [
        (words::NOT_NOW, Choice::NotNow),
        (words::LEAVE_OUT, Choice::LeaveOut),
        (words::OPEN_PAGE, Choice::OpenPage),
    ] {
        let id = ui.scope_id().with((&version, title));
        let response = ask_strip::button(ui, row, &mut x, id, title, left <= 0.0);
        if response.clicked() {
            chosen = Some(choice);
        }
    }
    let room = Rect::from_min_max(row.min, pos2(x.max(row.left()), row.bottom()));
    let whole = words::is_out(&version);
    let font = semibold(FONT);
    let text = controls::middle_cut(ui.painter(), &whole, room.width(), &font);
    super::cue_list::clipped(ui.painter(), room, 0.0, &text, &font, look.label);
    let id = ui.scope_id().with("a newer version");
    let response = ui.interact(room, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &whole));
    response.on_hover_text(&whole);
    chosen
}

impl App {
    /// Whether a show is on: a workspace open here, another computer's too, is in Show Mode or plays a cue.
    pub(super) fn show_is_on(&self) -> bool {
        (self.client.docs().iter())
            .any(|doc| doc.show_mode() || doc.store.active().next().is_some())
    }

    /// Looks for a newer version if it is time to, takes in the answer, and gives way to a show.
    pub(super) fn follow_updates(&mut self, ctx: &Context) {
        if self.ended || self.show_is_on() {
            self.updates.show_on();
            return;
        }
        let settled =
            self.opening == 0 && self.restoring.is_empty() && self.client.knows_its_shows();
        let now = self.now();
        let wait = (self.updates).step(now, settled, &mut self.prefs, &self.wake);
        if let Some(wait) = wait {
            ctx.request_repaint_after(Duration::from_secs_f64(wait.clamp(0.01, 60.0)));
        }
    }

    /// The menu item.
    pub(super) fn look_for_update(&mut self, key: Option<DocKey>) {
        if !self.show_is_on() {
            let now = self.now();
            self.updates.ask(key, now, &self.wake);
        }
    }

    pub(super) fn update_seen(&self, before: &Seen) -> Seen {
        let version = (self.updates.notice.as_ref()).map(|r| r.version.to_string());
        Seen {
            since: before.since.filter(|_| version == before.version),
            version,
            show_on: self.show_is_on(),
        }
    }

    pub(super) fn update_chosen(&mut self, key: Option<DocKey>, choice: Choice) {
        let Some(release) = self.updates.notice.take() else {
            return;
        };
        match choice {
            Choice::OpenPage => self.open_release(key, &release),
            Choice::LeaveOut => {
                let version = release.version.to_string();
                self.prefs.set_update_left_out(&version);
            }
            Choice::NotNow => {}
        }
    }

    fn open_release(&mut self, key: Option<DocKey>, release: &crate::updates::Release) {
        if let Err(e) = self.updates.open_page(release) {
            let text = words::not_opened(&release.page(), &e);
            self.problem(key, words::NOT_OPENED, text);
        }
    }

    /// Draws what was asked for over the window it was asked for in, or over the first one or the launcher once
    /// that is gone. A question has the window to itself.
    pub(super) fn show_update_window(&mut self, ctx: &Context, window: Option<DocKey>) {
        let Some((key, says)) = &self.updates.window else {
            return;
        };
        let open = key.filter(|k| self.client.doc(*k).is_some());
        let first = self.windows.first().map(|w| w.key);
        if open.or(first) != window || self.question_over(window).is_some() {
            return;
        }
        let own = self.updates.own();
        let (headline, text, page) = match says {
            Says::Looking => (words::LOOKING.to_owned(), words::LOOKING_NOTE.into(), None),
            Says::Newer(release) => {
                let headline = words::is_out(&release.version.to_string());
                (headline, words::newer_note(own), Some(release.clone()))
            }
            Says::Newest => (words::NEWEST.to_owned(), words::newest_note(own), None),
            Says::Unknown => (words::UNKNOWN.to_owned(), words::UNKNOWN_NOTE.into(), None),
        };
        let shown = alarm::Shown { headline, text };
        let place = (Align2::CENTER_TOP, vec2(0.0, 60.0));
        let id = Id::unique("a newer version, asked for");
        let buttons: &[&str] = match page {
            Some(_) => &[strings::DISMISS, words::OPEN_PAGE],
            None => &[strings::DISMISS],
        };
        let Some(clicked) = alarm::card(ctx, id, place, &shown, buttons) else {
            return;
        };
        self.updates.close_window();
        if clicked == 1
            && let Some(release) = page
        {
            self.open_release(window, &release);
        }
    }
}
