// SPDX-License-Identifier: GPL-3.0-or-later

//! The dialog over the settings window that edits an output route: its name, size, turn, rear
//! projection and scaling, and the display it is shown on here. Nothing is changed before OK,
//! which sends what differs as one undo step and then the display; a refusal keeps it open.

use eframe::egui::{self, Align, Rect, Ui, pos2, vec2};
use openlab_core::protocol::{Request, RouteEntry};
use openlab_core::stage_link::Display;
use openlab_core::{
    Command, MAX_ROUTE_PIXELS, OutputRoute, Partial, RouteId, RouteProperty, RouteScaling,
};

use super::stage_editor::{centred, name_popup, rule, words_at};
use super::{Answered, Form, live_field, part};
use crate::client::Answer;
use crate::strings::{self, settings as words};
use crate::ui::App;
use crate::ui::controls::{self, Button, Size};
use crate::ui::tool_window::{self, Tool, Which};
use crate::ui::window::{Do, View};

/// The dialog's width and insets, its label column, and its gaps: the macOS app's.
const WIDTH: f32 = 520.0;
const SIDE: f32 = 20.0;
const BOTTOM: f32 = 16.0;
const LABELS: f32 = 130.0;
const GAP: f32 = 14.0;
const ROW_GAP: f32 = 10.0;
const FIELD: f32 = 64.0;
const NOTE: f32 = 260.0;
/// How far under the settings window's top it opens.
const DROP: f32 = 80.0;

const ROTATIONS: [u16; 4] = [0, 90, 180, 270];
const SCALINGS: [RouteScaling; 4] = [
    RouteScaling::Fill,
    RouteScaling::Fit,
    RouteScaling::Stretch,
    RouteScaling::Centre,
];

pub struct Dialog {
    /// The route as it was when the dialog opened: what differs from it is sent.
    original: OutputRoute,
    /// Its entry in this computer's list then: the display it was on.
    entry: Option<RouteEntry>,
    displays: Vec<Display>,
    name: String,
    width: String,
    height: String,
    rotation: u16,
    scaling: RouteScaling,
    rear: bool,
    display: Option<String>,
    message: String,
    /// OK was pressed and is not answered yet.
    saving: bool,
    tall: Option<f32>,
    new: bool,
}

impl Dialog {
    pub fn new(route: &OutputRoute, entry: Option<RouteEntry>, displays: Vec<Display>) -> Self {
        Self {
            name: route.name.clone(),
            width: route.width.to_string(),
            height: route.height.to_string(),
            rotation: route.rotation,
            scaling: route.scaling,
            rear: route.rear_projection,
            display: entry
                .as_ref()
                .and_then(|e| e.mapping.as_ref())
                .map(|m| m.display.clone()),
            original: route.clone(),
            entry,
            displays,
            message: String::new(),
            saving: false,
            tall: None,
            new: true,
        }
    }

    pub fn route(&self) -> RouteId {
        self.original.id
    }

    /// The display the route was on when the dialog opened, and the part of it.
    fn own(&self) -> Option<(&str, Option<Partial>)> {
        let mapping = self.entry.as_ref()?.mapping.as_ref()?;
        Some((&mapping.display, mapping.partial))
    }

    /// The size of the display chosen, or of the part of it the route is on; none with no
    /// display, or one that is not connected.
    fn display_size(&self) -> Option<(u32, u32)> {
        let id = self.display.as_ref()?;
        let display = self.displays.iter().find(|d| d.id == *id)?;
        let own = self.own().filter(|(own, _)| own == id);
        let part = own.and_then(|(_, part)| part);
        Some(match part {
            Some(part) => {
                let [left, top, right, bottom] = part.rect(display.width, display.height);
                (right.saturating_sub(left), bottom.saturating_sub(top))
            }
            None => (display.width, display.height),
        })
    }

    /// A quarter turn swaps the width and the height, so the route keeps its shape.
    fn turn(&mut self, rotation: u16) {
        if rotation % 180 != self.rotation % 180 {
            std::mem::swap(&mut self.width, &mut self.height);
        }
        self.rotation = rotation;
    }

    /// What OK changes, or why it cannot be.
    fn changes(&self) -> Result<Vec<Command>, String> {
        if self.name.trim().is_empty() {
            return Err(words::BAD_ROUTE_NAME.to_owned());
        }
        let side = |text: &str| {
            let side = text.trim().parse::<u32>().ok();
            side.filter(|s| (1..=MAX_ROUTE_PIXELS).contains(s))
        };
        let (Some(width), Some(height)) = (side(&self.width), side(&self.height)) else {
            return Err(words::bad_route_size(MAX_ROUTE_PIXELS));
        };
        let was = &self.original;
        let changes = [
            (self.name != was.name).then(|| RouteProperty::Name {
                value: self.name.clone(),
            }),
            ((width, height) != (was.width, was.height))
                .then_some(RouteProperty::Size { width, height }),
            (self.rotation != was.rotation).then_some(RouteProperty::Rotation {
                value: self.rotation,
            }),
            (self.scaling != was.scaling).then_some(RouteProperty::Scaling {
                value: self.scaling,
            }),
            (self.rear != was.rear_projection)
                .then_some(RouteProperty::RearProjection { value: self.rear }),
        ];
        let id = was.id;
        Ok(changes
            .into_iter()
            .flatten()
            .map(|property| Command::SetRouteProperty { id, property })
            .collect())
    }

    /// The name of a display in the pop-up; one that is not connected is marked.
    fn display_name(&self, id: Option<&str>) -> String {
        let Some(id) = id else {
            return words::NO_DISPLAY.to_owned();
        };
        match self.displays.iter().find(|d| d.id == id) {
            Some(d) => words::display(&d.name, d.width, d.height),
            None => {
                let mapping = self.entry.as_ref().and_then(|e| e.mapping.as_ref());
                words::display_absent(mapping.map_or("", |m| &m.name))
            }
        }
    }
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    let Some(mut dialog) = view.win.settings.route_dialog.take() else {
        return;
    };
    let which = Which::of(Tool::RouteEditor);
    let tall = dialog.tall.unwrap_or(Tool::RouteEditor.spec().size.y);
    let opening = std::mem::take(&mut dialog.new);
    let mut open = true;
    let answered = tool_window::show_over(
        ctx,
        view,
        which,
        vec2(WIDTH, tall),
        (Which::of(Tool::Settings), DROP),
        words::ROUTE_TITLE,
        &mut open,
        |ui, view| {
            let whole = super::inside(ui);
            draw(ui, view, &mut dialog, whole, opening)
        },
    );
    if opening {
        super::to_front(ctx, view.win.key.0, which);
    }
    let answered = answered.flatten();
    if !open || answered == Some(Answered::Cancel) {
        return;
    }
    if answered == Some(Answered::Ok) && !dialog.saving {
        match dialog.changes() {
            Err(why) => dialog.message = why,
            Ok(changes) if changes.is_empty() && !display_changed(&dialog) => return,
            Ok(changes) => {
                dialog.message.clear();
                dialog.saving = true;
                save(view, &dialog, changes);
            }
        }
    }
    view.win.settings.route_dialog = Some(dialog);
}

fn display_changed(dialog: &Dialog) -> bool {
    dialog.display.as_deref() != dialog.own().map(|(display, _)| display)
}

/// Sends the route's edits as one undo step, then its display, and closes the dialog when both
/// are done.
fn save(view: &mut View<'_>, dialog: &Dialog, mut changes: Vec<Command>) {
    let route = dialog.route();
    let display = display_changed(dialog).then(|| Request::SetRouteDisplay {
        route,
        display: dialog.display.clone(),
        partial: None,
    });
    let finish = move |app: &mut App, key, answer: Answer| {
        let Some(window) = app.window_mut(key) else {
            return;
        };
        window.settings.refresh();
        let mine = window.settings.route_dialog.as_mut();
        let Some(dialog) = mine.filter(|d| d.route() == route) else {
            // Cancelled meanwhile: a refusal is said on the page.
            if let Err(failure) = answer {
                window.settings.problem = Some(strings::failure(&failure));
            }
            return;
        };
        match answer {
            Ok(_) => window.settings.route_dialog = None,
            Err(failure) => {
                dialog.saving = false;
                dialog.message = strings::failure(&failure);
                let gone = app.client.doc(key).is_some_and(|doc| {
                    let routes = &doc.store.workspace().routes;
                    !routes.iter().any(|r| r.id == route)
                });
                if gone
                    && let Some(dialog) = app
                        .window_mut(key)
                        .and_then(|w| w.settings.route_dialog.as_mut())
                {
                    dialog.message = words::ROUTE_GONE.to_owned();
                }
            }
        }
    };
    let edit = match (changes.len(), changes.pop()) {
        (_, None) => None,
        (1, only) => only,
        (_, last) => {
            changes.extend(last);
            Some(Command::Transaction { commands: changes })
        }
    };
    match (edit, display) {
        (Some(edit), display) => view.out.push(Do::SettingsThen(
            edit,
            None,
            Box::new(move |app, key, answer| match (answer, display) {
                (Ok(_), Some(request)) => {
                    let call = app.client.request(key, request);
                    app.then(call, move |app, answer| finish(app, key, answer));
                }
                (answer, _) => finish(app, key, answer),
            }),
        )),
        (None, Some(request)) => view.out.push(Do::Ask(request, Box::new(finish))),
        (None, None) => {}
    }
}

fn draw(
    ui: &mut Ui,
    view: &mut View<'_>,
    dialog: &mut Dialog,
    whole: Rect,
    opening: bool,
) -> Option<Answered> {
    let look = view.look;
    let regular = controls::font(Size::Regular);
    let keys = super::dialog_keys(ui);
    let locked = view.doc.edit_refusal().is_some();
    // Cancel closes it whatever may be changed.
    let mut foot = part(ui, whole, whole);
    if locked {
        ui.disable();
    }
    let left = whole.left() + SIDE + LABELS + 8.0;
    let right = whole.right() - SIDE;
    let row = Size::Regular.height();
    let mut y = whole.top() + SIDE;
    let label = |ui: &mut Ui, cy: f32, text: &str| {
        words_at(
            ui,
            (left - 8.0, Align::Max),
            cy,
            text,
            regular.clone(),
            look.label,
            None,
        );
    };

    let cy = y + row / 2.0;
    label(ui, cy, words::STAGE_NAME_LABEL);
    let height = Size::Regular.field_height();
    let mut cell = part(ui, centred(left, right - left, height, cy), whole);
    let response = live_field(
        &mut cell,
        words::COL_NAME,
        &mut dialog.name,
        right - left,
        Align::Min,
    );
    if opening {
        response.request_focus();
        crate::ui::cue_list::select_all(ui.ctx(), response.id);
    }
    y += row + ROW_GAP;

    let cy = y + row / 2.0;
    label(ui, cy, words::SIZE_LABEL);
    let mut cell = part(ui, centred(left, FIELD, height, cy), whole);
    live_field(
        &mut cell,
        words::WIDTH_PIXELS,
        &mut dialog.width,
        FIELD,
        Align::Max,
    );
    let by = words_at(
        ui,
        (left + FIELD + 6.0, Align::Min),
        cy,
        "\u{d7}",
        regular.clone(),
        look.label_dim,
        None,
    );
    let x = by.rect.right() + 6.0;
    let mut cell = part(ui, centred(x, FIELD, height, cy), whole);
    live_field(
        &mut cell,
        words::HEIGHT_PIXELS,
        &mut dialog.height,
        FIELD,
        Align::Max,
    );
    let size = dialog.display_size();
    let button = Button::new(words::USE_DISPLAY_SIZE);
    let w = button.fitting(ui).x;
    let mut cell = part(ui, centred(x + FIELD + 16.0, w, row, cy), whole);
    if size.is_none() {
        cell.disable();
    }
    if button
        .show(&mut cell)
        .on_hover_text(words::USE_DISPLAY_SIZE_TIP)
        .clicked()
        && let Some((width, height)) = size
    {
        dialog.width = width.to_string();
        dialog.height = height.to_string();
    }
    y += row + ROW_GAP;

    let cy = y + row / 2.0;
    label(ui, cy, words::ROTATION_LABEL);
    let turns = ROTATIONS.map(words::degrees);
    let shown = words::degrees(dialog.rotation);
    let w = controls::popup_width(ui, &turns, Size::Regular);
    let mut cell = part(ui, centred(left, w, row, cy), whole);
    let picked = popup(&mut cell, words::ROTATION_LABEL, &shown, w, &turns);
    if let Some(turn) = picked.and_then(|i| ROTATIONS.get(i)) {
        dialog.turn(*turn);
    }
    let x = left + w + GAP;
    let mut cell = part(ui, centred(x, right - x, Size::Regular.check(), cy), whole);
    let tick = super::tick_of(dialog.rear);
    if controls::check(&mut cell, tick, words::REAR, Size::Regular)
        .on_hover_text(words::REAR_TIP)
        .clicked()
    {
        dialog.rear = !dialog.rear;
    }
    y += row + ROW_GAP;

    let cy = y + row / 2.0;
    label(ui, cy, words::SCALING_LABEL);
    let names = SCALINGS.map(words::scaling);
    let w = controls::popup_width(ui, &names, Size::Regular);
    let mut cell = part(ui, centred(left, w, row, cy), whole);
    let shown = words::scaling(dialog.scaling);
    let picked = popup(&mut cell, words::SCALING_LABEL, shown, w, &names);
    if let Some(scaling) = picked.and_then(|i| SCALINGS.get(i)) {
        dialog.scaling = *scaling;
    }
    y += row + ROW_GAP;

    let note = Rect::from_min_size(pos2(left, y), vec2(NOTE, 0.0));
    let mut cell = part(ui, note.expand2(vec2(0.0, 0.0)), whole);
    cell.set_clip_rect(whole);
    y += Form::new(&cell).words(
        &mut cell,
        0.0,
        NOTE,
        words::scaling_note(dialog.scaling),
        controls::font(Size::Small),
        look.label_dim,
    );
    y += GAP;
    rule(
        ui,
        Rect::from_min_max(pos2(whole.left() + SIDE, y), pos2(right, y + 1.0)),
    );
    y += 1.0 + GAP;

    let cy = y + row / 2.0;
    label(ui, cy, words::DISPLAY_LABEL);
    let mut ids: Vec<Option<String>> = vec![None];
    ids.extend(dialog.displays.iter().map(|d| Some(d.id.clone())));
    // The route's own, not connected now, stays listed.
    let own = dialog.own().map(|(display, _)| display.to_owned());
    if own.is_some() && !ids.contains(&own) {
        ids.push(own);
    }
    let names: Vec<String> = ids
        .iter()
        .map(|id| dialog.display_name(id.as_deref()))
        .collect();
    let shown = dialog.display_name(dialog.display.as_deref());
    let w = controls::popup_width(ui, &names, Size::Regular).min(right - left);
    let mut cell = part(ui, centred(left, w, row, cy), whole);
    super::off_elsewhere(&mut cell, view);
    let picked = popup(&mut cell, words::DISPLAY_LABEL, &shown, w, &names);
    if let Some(id) = picked.and_then(|i| ids.get(i)) {
        dialog.display.clone_from(id);
    }
    y += row + ROW_GAP;

    // With no display the size read is the route's own.
    let line = Size::Regular.line();
    label(ui, y + line / 2.0, words::DISPLAY_SIZE_LABEL);
    let (width, height) = dialog
        .display_size()
        .unwrap_or((dialog.original.width, dialog.original.height));
    words_at(
        ui,
        (left, Align::Min),
        y + line / 2.0,
        &words::pixel_size(width, height),
        regular.clone(),
        look.label,
        None,
    );
    y += line + GAP;

    let cancel = Button::new(words::CANCEL);
    let ok = Button::new(strings::OK).default_button(true);
    let (cancel_w, ok_w) = (cancel.fitting(ui).x, ok.fitting(ui).x);
    let from = pos2(whole.left() + SIDE, y);
    let room = right - ok_w - cancel_w - 2.0 * ROW_GAP - from.x;
    let tall = super::message_at(ui, from, room, &dialog.message, Size::Regular).max(row);
    let cy = y + tall / 2.0;
    let mut cell = part(ui, centred(right - ok_w, ok_w, row, cy), whole);
    let done = ok.show(&mut cell).clicked();
    let x = right - ok_w - ROW_GAP - cancel_w;
    let mut cell = part(&mut foot, centred(x, cancel_w, row, cy), whole);
    let cancelled = cancel.show(&mut cell).clicked();
    y += tall + BOTTOM;
    dialog.tall = Some(y - whole.top());
    if cancelled {
        Some(Answered::Cancel)
    } else if done {
        Some(Answered::Ok)
    } else {
        keys.filter(|k| !locked || *k == Answered::Cancel)
    }
}

/// A pop-up of `titles` named `name`: which was picked.
fn popup<T: AsRef<str>>(
    ui: &mut Ui,
    name: &str,
    shown: &str,
    width: f32,
    titles: &[T],
) -> Option<usize> {
    let (response, picked) = controls::popup(ui, shown, Some(width), Size::Regular, false, |ui| {
        titles.iter().enumerate().fold(None, |picked, (i, title)| {
            let on = controls::menu_choice(ui, title.as_ref() == shown, title.as_ref()).clicked();
            picked.or(on.then_some(i))
        })
    });
    name_popup(&response, name, shown);
    picked.flatten()
}
