// SPDX-License-Identifier: GPL-3.0-or-later
//! Controls drawn as the macOS app's AppKit controls draw: the same sizes, insets, corner radii,
//! faces and focus ring, in both appearances. The numbers are AppKit's own, read from its
//! controls (their fitting sizes, and pictures of each state at two pixels a point).
//!
//! A face is AppKit's: the text colour's white (dark) or black (light) at a small alpha over the
//! window, darker pressed and half as strong while disabled. A ticked box, a chosen radio button
//! and the default button take the accent colour, as in the front window.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::theme::Look;

/// AppKit's control sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    #[default]
    Regular,
    Small,
    Mini,
}

impl Size {
    /// The system font's size for the control size.
    pub fn font(self) -> f32 {
        match self {
            Self::Regular => 13.0,
            Self::Small => 11.0,
            Self::Mini => 9.0,
        }
    }
    /// A line of that font, as AppKit lays it out.
    pub fn line(self) -> f32 {
        match self {
            Self::Regular => 16.0,
            Self::Small => 13.0,
            Self::Mini => 11.0,
        }
    }
    /// A push button's or pop-up's height.
    pub fn height(self) -> f32 {
        match self {
            Self::Regular => 24.0,
            Self::Small => 20.0,
            Self::Mini => 16.0,
        }
    }
    /// A push button's room each side of its title.
    fn pad(self) -> f32 {
        match self {
            Self::Regular => 12.0,
            Self::Small => 10.0,
            Self::Mini => 8.0,
        }
    }
    /// Corners of a button, pop-up, field or segmented control.
    pub fn radius(self) -> f32 {
        match self {
            Self::Regular => 6.0,
            Self::Small => 5.0,
            Self::Mini => 4.0,
        }
    }
    /// A text field's height.
    pub fn field_height(self) -> f32 {
        match self {
            Self::Regular => 24.0,
            Self::Small => 22.0,
            Self::Mini => 18.0,
        }
    }
    /// A check box or radio button's side.
    fn mark(self) -> f32 {
        match self {
            Self::Regular => 16.0,
            Self::Small => 14.0,
            Self::Mini => 12.0,
        }
    }
    fn mark_gap(self) -> f32 {
        match self {
            Self::Regular => 6.0,
            Self::Small => 4.0,
            Self::Mini => 3.0,
        }
    }
    /// A pop-up's text inset and the room its chevrons take at the right.
    fn popup_insets(self) -> (f32, f32) {
        match self {
            Self::Regular => (12.0, 36.0),
            Self::Small => (10.0, 30.0),
            Self::Mini => (8.0, 24.0),
        }
    }
    /// A segment's room each side of its title.
    fn segment_pad(self) -> f32 {
        match self {
            Self::Regular => 10.0,
            Self::Small => 9.0,
            Self::Mini => 7.0,
        }
    }
}

/// The system font at a control size.
pub fn font(size: Size) -> FontId {
    FontId::proportional(size.font())
}

/// The state a control is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Normal,
    Hovered,
    Pressed,
    Disabled,
}

impl State {
    pub fn of(ui: &Ui, response: &Response) -> Self {
        if !ui.is_enabled() {
            Self::Disabled
        } else if response.is_pointer_button_down_on() {
            Self::Pressed
        } else if response.hovered() {
            Self::Hovered
        } else {
            Self::Normal
        }
    }
}

/// The text colour's own tone at `alpha`: white over the dark window, black over the light one.
pub fn tone(look: &Look, alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let a = a as u8;
    if look.dark {
        Color32::from_white_alpha(a)
    } else {
        Color32::from_black_alpha(a)
    }
}

/// A button's or pop-up's face. AppKit draws no other change on hover.
pub fn face(look: &Look, state: State) -> Color32 {
    tone(
        look,
        match state {
            State::Normal | State::Hovered => 0.08,
            State::Pressed => 0.17,
            State::Disabled => 0.04,
        },
    )
}

/// A chosen segment's face, laid over the control's own face.
pub fn chosen_face(look: &Look, state: State) -> Color32 {
    tone(
        look,
        match state {
            State::Disabled => 0.06,
            State::Pressed => 0.2,
            State::Normal | State::Hovered => 0.126,
        },
    )
}

/// The text on a control.
pub fn ink(look: &Look, enabled: bool) -> Color32 {
    if enabled { look.text } else { look.faint }
}

/// The keyboard focus ring: a band two points wide hugging `rect`'s shape outside it.
pub fn focus_ring(painter: &egui::Painter, rect: Rect, radius: f32, look: &Look) {
    painter.rect_stroke(
        rect.expand(1.0),
        CornerRadius::same(corner(radius + 1.0)),
        Stroke::new(2.0, look.focus),
        StrokeKind::Middle,
    );
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn corner(radius: f32) -> u8 {
    radius.clamp(0.0, 255.0).round() as u8
}

/// `rect` with its corners rounded to `radius`, as egui wants them.
pub fn rounded(radius: f32) -> CornerRadius {
    CornerRadius::same(corner(radius))
}

/// Whether the widget has the keyboard focus and should show the ring.
fn ringed(ui: &Ui, response: &Response) -> bool {
    response.has_focus() && ui.is_enabled()
}

/// What a button shows.
#[derive(Clone, Copy, Debug)]
pub enum Content<'a> {
    Text(&'a str),
    /// One of the macOS app's drawings (`svg`), named for screen readers.
    Icon(&'static str, &'a str),
}

/// AppKit's button bezels the macOS app uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bezel {
    /// A rounded push button.
    #[default]
    Push,
    /// The rounded rectangle bezel (`roundRect`).
    RoundRect,
    /// A small capsule for a row (`inline`).
    Inline,
    /// A toolbar button: no face until it is pressed (`texturedRounded`).
    Textured,
    /// No bezel at all.
    Borderless,
    /// A face that fills its frame (`regularSquare`), for big buttons.
    Square,
}

/// A button as AppKit draws it.
#[derive(Clone, Copy, Debug)]
pub struct Button<'a> {
    content: Content<'a>,
    size: Size,
    bezel: Bezel,
    default: bool,
    on: bool,
    width: Option<f32>,
    height: Option<f32>,
}

impl<'a> Button<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            content: Content::Text(text),
            size: Size::Regular,
            bezel: Bezel::Push,
            default: false,
            on: false,
            width: None,
            height: None,
        }
    }
    pub fn icon(drawing: &'static str, name: &'a str) -> Self {
        Self {
            content: Content::Icon(drawing, name),
            ..Self::new(name)
        }
    }
    pub fn size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }
    pub fn bezel(mut self, bezel: Bezel) -> Self {
        self.bezel = bezel;
        self
    }
    /// The default button (Return presses it): the accent colour, white text.
    pub fn default_button(mut self, default: bool) -> Self {
        self.default = default;
        self
    }
    /// A toggle that is on: drawn as pressed in.
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    /// A width of its own rather than the title's.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// AppKit's fitting size.
    pub fn fitting(&self, ui: &Ui) -> Vec2 {
        let s = self.size;
        let (pad, height) = match self.bezel {
            Bezel::Push | Bezel::RoundRect | Bezel::Square => (s.pad(), s.height()),
            Bezel::Inline => (3.0, s.line() + 2.0),
            Bezel::Textured => (8.0, s.height() - 1.0),
            Bezel::Borderless => (0.0, s.line()),
        };
        let inner = match self.content {
            Content::Text(text) => text_width(ui, text, s).ceil(),
            Content::Icon(..) => s.line(),
        };
        vec2(
            self.width.unwrap_or(inner + 2.0 * pad),
            self.height.unwrap_or(height),
        )
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let size = self.fitting(ui);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let enabled = ui.is_enabled();
        let name = match self.content {
            Content::Text(text) | Content::Icon(_, text) => text,
        };
        response.widget_info(|| {
            if self.on {
                WidgetInfo::selected(Role::Button, enabled, true, name)
            } else {
                WidgetInfo::labeled(Role::Button, enabled, name)
            }
        });
        if ui.is_rect_visible(rect) {
            self.paint(ui, rect, &response);
        }
        response
    }

    fn paint(&self, ui: &Ui, rect: Rect, response: &Response) {
        let look = Look::from(ui);
        let painter = ui.painter();
        let mut state = State::of(ui, response);
        if self.on && state != State::Disabled {
            state = State::Pressed;
        }
        let radius = match self.bezel {
            Bezel::Inline => rect.height() / 2.0,
            Bezel::Textured => self.size.radius(),
            _ => self.size.radius().min(rect.height() / 2.0),
        };
        let accent = self.default && state != State::Disabled;
        let fill = match self.bezel {
            Bezel::Borderless => None,
            Bezel::Textured => (state == State::Pressed).then(|| tone(&look, 0.1)),
            _ if accent => Some(if state == State::Pressed {
                look.accent.gamma_multiply(0.8)
            } else {
                look.accent
            }),
            _ => Some(face(&look, state)),
        };
        if let Some(fill) = fill {
            painter.rect_filled(rect, rounded(radius), fill);
        }
        if ringed(ui, response) {
            focus_ring(painter, rect, radius, &look);
        }
        let colour = if accent {
            Color32::WHITE
        } else if self.bezel == Bezel::Borderless && state == State::Pressed {
            look.dim
        } else {
            ink(&look, state != State::Disabled)
        };
        match self.content {
            Content::Text(text) => {
                let galley = painter.layout_no_wrap(text.to_owned(), font(self.size), colour);
                let inner = rect.shrink2(vec2(self.size.pad().min(rect.width() / 4.0), 0.0));
                let galley = if galley.size().x > inner.width() {
                    truncated(ui, text, self.size, inner.width(), colour)
                } else {
                    galley
                };
                let at = pos2(
                    rect.center().x - galley.size().x / 2.0,
                    rect.center().y - galley.size().y / 2.0,
                );
                painter.galley(at.round(), galley, colour);
            }
            Content::Icon(drawing, _) => {
                let side = self.size.line().min(rect.height());
                super::svg::paint(
                    painter,
                    Rect::from_center_size(rect.center(), vec2(side, side)),
                    drawing,
                    colour,
                );
            }
        }
    }
}

/// A push button with a title, at the regular size.
pub fn push(ui: &mut Ui, text: &str) -> Response {
    Button::new(text).show(ui)
}

/// The width `text` takes in the system font at `size`.
pub fn text_width(ui: &Ui, text: &str, size: Size) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font(size), Color32::WHITE)
        .size()
        .x
}

/// `text` cut at its tail with an ellipsis to fit `width`, as AppKit truncates a title.
pub fn truncated(
    ui: &Ui,
    text: &str,
    size: Size,
    width: f32,
    colour: Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font(size), colour);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

/// A check box's three states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tick {
    Off,
    On,
    Mixed,
}

/// A check box with its title; a click flips `on`. Returns the box's response.
pub fn checkbox(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    let mut response = check(
        ui,
        if *on { Tick::On } else { Tick::Off },
        text,
        Size::Regular,
    );
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response
}

/// A check box drawn in `tick`; the caller acts on a click.
pub fn check(ui: &mut Ui, tick: Tick, text: &str, size: Size) -> Response {
    let response = mark_and_title(ui, text, size, Role::CheckBox, tick != Tick::Off);
    if ui.is_rect_visible(response.rect) {
        let look = Look::from(ui);
        let state = State::of(ui, &response);
        let side = size.mark();
        let r = Rect::from_min_size(
            pos2(response.rect.left(), response.rect.center().y - side / 2.0),
            vec2(side, side),
        );
        let painter = ui.painter();
        let radius = side * 0.3;
        let lit = tick != Tick::Off && state != State::Disabled;
        let fill = if lit {
            if state == State::Pressed {
                look.accent.gamma_multiply(0.8)
            } else {
                look.accent
            }
        } else {
            tone(
                &look,
                match state {
                    State::Pressed => 0.17,
                    State::Disabled => 0.05,
                    _ => 0.098,
                },
            )
        };
        painter.rect_filled(r, rounded(radius), fill);
        let mark = if lit {
            Color32::WHITE
        } else {
            ink(&look, state != State::Disabled)
        };
        let stroke = Stroke::new(side / 8.0, mark);
        match tick {
            Tick::On => {
                let p = |x: f32, y: f32| pos2(r.left() + x * side, r.top() + y * side);
                painter.add(Shape::line(
                    vec![p(0.27, 0.52), p(0.43, 0.7), p(0.73, 0.3)],
                    stroke,
                ));
            }
            Tick::Mixed => {
                painter.line_segment(
                    [
                        pos2(r.left() + side * 0.28, r.center().y),
                        pos2(r.right() - side * 0.28, r.center().y),
                    ],
                    stroke,
                );
            }
            Tick::Off => {}
        }
        if ringed(ui, &response) {
            focus_ring(painter, r, radius, &look);
        }
    }
    response
}

/// A radio button with its title; the caller acts on a click.
pub fn radio(ui: &mut Ui, on: bool, text: &str) -> Response {
    let response = mark_and_title(ui, text, Size::Regular, Role::RadioButton, on);
    if ui.is_rect_visible(response.rect) {
        let look = Look::from(ui);
        let state = State::of(ui, &response);
        let side = Size::Regular.mark();
        let centre = pos2(response.rect.left() + side / 2.0, response.rect.center().y);
        let painter = ui.painter();
        let lit = on && state != State::Disabled;
        let fill = if lit {
            look.accent
        } else {
            tone(
                &look,
                if state == State::Disabled {
                    0.05
                } else {
                    0.098
                },
            )
        };
        painter.circle_filled(centre, side / 2.0, fill);
        if on {
            let dot = if lit { Color32::WHITE } else { look.faint };
            painter.circle_filled(centre, side * 0.16, dot);
        }
        if ringed(ui, &response) {
            let r = Rect::from_center_size(centre, vec2(side, side));
            focus_ring(painter, r, side / 2.0, &look);
        }
    }
    response
}

/// Lays out a check box's or radio button's mark and title and says what it is.
fn mark_and_title(ui: &mut Ui, text: &str, size: Size, role: Role, on: bool) -> Response {
    let title = if text.is_empty() {
        0.0
    } else {
        size.mark_gap() + text_width(ui, text, size).ceil()
    };
    let height = size.mark().max(size.line());
    let (rect, response) =
        ui.allocate_exact_size(vec2(size.mark() + title, height), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(role, enabled, on, text));
    if !text.is_empty() && ui.is_rect_visible(rect) {
        let look = Look::from(ui);
        ui.painter().text(
            pos2(rect.left() + size.mark() + size.mark_gap(), rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font(size),
            ink(&look, enabled),
        );
    }
    response
}

/// A pop-up button showing `chosen`; a click opens `menu` under it. A pull-down (`pulls_down`)
/// shows one chevron instead of two.
pub fn popup<R>(
    ui: &mut Ui,
    chosen: &str,
    width: Option<f32>,
    size: Size,
    pulls_down: bool,
    menu: impl FnOnce(&mut Ui) -> R,
) -> (Response, Option<R>) {
    let (left, right) = size.popup_insets();
    let want = width.unwrap_or_else(|| text_width(ui, chosen, size).ceil() + left + right);
    let (rect, response) = ui.allocate_exact_size(vec2(want, size.height()), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, chosen);
        info.current_text_value = Some(chosen.to_owned());
        info
    });
    if ui.is_rect_visible(rect) {
        let look = Look::from(ui);
        let state = State::of(ui, &response);
        let painter = ui.painter();
        let radius = size.radius();
        painter.rect_filled(rect, rounded(radius), face(&look, state));
        if ringed(ui, &response) {
            focus_ring(painter, rect, radius, &look);
        }
        let colour = ink(&look, state != State::Disabled);
        let text_room = (rect.width() - left - right + 8.0).max(0.0);
        let galley = truncated(ui, chosen, size, text_room, colour);
        painter.galley(
            pos2(rect.left() + left, rect.center().y - galley.size().y / 2.0).round(),
            galley,
            colour,
        );
        chevrons(painter, rect, size, pulls_down, colour);
    }
    let shown = egui::Popup::menu(&response)
        .gap(2.0)
        .show(menu)
        .map(|inner| inner.inner);
    (response, shown)
}

/// The pop-up's chevrons at the right of `rect`: up and down, or one down for a pull-down.
fn chevrons(painter: &egui::Painter, rect: Rect, size: Size, pulls_down: bool, colour: Color32) {
    let (w, h) = match size {
        Size::Regular => (7.5, 10.0),
        Size::Small => (6.0, 8.5),
        Size::Mini => (5.0, 7.0),
    };
    let right = match size {
        Size::Regular => 10.0,
        Size::Small => 9.0,
        Size::Mini => 7.0,
    };
    let x0 = rect.right() - right - w;
    let cy = rect.center().y;
    let stroke = Stroke::new(1.5, colour);
    let vee = |top: f32, up: bool| {
        let tip = if up { top } else { top + h * 0.4 };
        let ends = if up { top + h * 0.4 } else { top };
        vec![pos2(x0, ends), pos2(x0 + w / 2.0, tip), pos2(x0 + w, ends)]
    };
    if pulls_down {
        painter.add(Shape::line(vee(cy - h * 0.2, false), stroke));
    } else {
        painter.add(Shape::line(vee(cy - h / 2.0, true), stroke));
        painter.add(Shape::line(vee(cy + h * 0.1, false), stroke));
    }
}

/// One segment of a segmented control.
#[derive(Clone, Copy, Debug)]
pub struct Segment<'a> {
    pub content: Content<'a>,
    pub enabled: bool,
}

impl<'a> Segment<'a> {
    pub fn text(text: &'a str) -> Self {
        Self {
            content: Content::Text(text),
            enabled: true,
        }
    }
    pub fn icon(drawing: &'static str, name: &'a str) -> Self {
        Self {
            content: Content::Icon(drawing, name),
            enabled: true,
        }
    }
}

/// A segmented control: one face, a thin line between segments and the `chosen` one darker.
/// `width` is each segment's own width, else its title's. Returns the segment clicked.
pub fn segments(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    parts: &[Segment<'_>],
    chosen: Option<usize>,
    size: Size,
    width: Option<f32>,
) -> Option<usize> {
    let id = ui.make_persistent_id(salt);
    let pad = size.segment_pad();
    let widths: Vec<f32> = parts
        .iter()
        .map(|part| {
            width.unwrap_or_else(|| match part.content {
                Content::Text(text) => text_width(ui, text, size).ceil() + 2.0 * pad,
                Content::Icon(..) => size.line() + 2.0 * pad,
            })
        })
        .collect();
    let total = widths.iter().sum::<f32>() + parts.len().saturating_sub(1) as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(total, size.height()), Sense::hover());
    let look = Look::from(ui);
    let radius = size.radius();
    let enabled = ui.is_enabled();
    ui.painter().rect_filled(
        rect,
        rounded(radius),
        face(
            &look,
            if enabled {
                State::Normal
            } else {
                State::Disabled
            },
        ),
    );
    let mut clicked = None;
    let mut x = rect.left();
    for (i, (part, w)) in parts.iter().zip(&widths).enumerate() {
        let cell = Rect::from_min_size(pos2(x, rect.top()), vec2(*w, rect.height()));
        let live = enabled && part.enabled;
        let response = ui.interact(
            cell,
            id.with(i),
            if live { Sense::click() } else { Sense::hover() },
        );
        let name = match part.content {
            Content::Text(text) | Content::Icon(_, text) => text,
        };
        let is_chosen = chosen == Some(i);
        response.widget_info(|| {
            if chosen.is_some() {
                WidgetInfo::selected(Role::Tab, live, is_chosen, name)
            } else {
                WidgetInfo::labeled(Role::Button, live, name)
            }
        });
        let state = if !live {
            State::Disabled
        } else {
            State::of(ui, &response)
        };
        let corners = CornerRadius {
            nw: if i == 0 { corner(radius) } else { 0 },
            sw: if i == 0 { corner(radius) } else { 0 },
            ne: if i + 1 == parts.len() {
                corner(radius)
            } else {
                0
            },
            se: if i + 1 == parts.len() {
                corner(radius)
            } else {
                0
            },
        };
        if is_chosen {
            ui.painter()
                .rect_filled(cell, corners, chosen_face(&look, state));
        } else if state == State::Pressed {
            ui.painter().rect_filled(cell, corners, tone(&look, 0.1));
        }
        if i + 1 < parts.len() && chosen != Some(i) && chosen != Some(i + 1) {
            let line_x = cell.right() + 0.5;
            ui.painter().line_segment(
                [
                    pos2(line_x, rect.top() + rect.height() * 0.25),
                    pos2(line_x, rect.bottom() - rect.height() * 0.25),
                ],
                Stroke::new(1.0, tone(&look, 0.1)),
            );
        }
        let colour = ink(&look, live);
        match part.content {
            Content::Text(text) => {
                ui.painter().text(
                    cell.center(),
                    Align2::CENTER_CENTER,
                    text,
                    font(size),
                    colour,
                );
            }
            Content::Icon(drawing, _) => {
                let side = size.line();
                super::svg::paint(
                    ui.painter(),
                    Rect::from_center_size(cell.center(), vec2(side, side)),
                    drawing,
                    colour,
                );
            }
        }
        if response.clicked() {
            clicked = Some(i);
        }
        x = cell.right() + 1.0;
    }
    clicked
}

/// One tab of a tab strip: its title and whether it carries the corner mark (a tab whose
/// settings differ from the default, as the Levels tab of a cue routed beyond it).
#[derive(Clone, Copy, Debug)]
pub struct Tab<'a> {
    pub title: &'a str,
    pub marked: bool,
}

/// The inspector's tab strip, as the macOS app draws it: 24 points high, each tab its title in
/// the small system font with twelve points each side, the chosen one tinted with an accent line
/// along its foot. Returns the tab clicked.
pub fn tab_strip(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    tabs: &[Tab<'_>],
    chosen: Option<usize>,
) -> Option<usize> {
    let id = ui.make_persistent_id(salt);
    let look = Look::from(ui);
    let enabled = ui.is_enabled();
    let mut clicked = None;
    for (i, tab) in tabs.iter().enumerate() {
        let width = text_width(ui, tab.title, Size::Small).ceil() + 2.0 * TAB_PAD;
        let (rect, _) = ui.allocate_exact_size(vec2(width, TAB_HEIGHT), Sense::hover());
        let response = ui.interact(rect, id.with(i), Sense::click());
        let is_chosen = chosen == Some(i);
        response.widget_info(|| WidgetInfo::selected(Role::Tab, enabled, is_chosen, tab.title));
        let painter = ui.painter();
        if is_chosen {
            painter.rect_filled(rect, 0, tone(&look, 0.1));
            painter.rect_filled(
                Rect::from_min_max(pos2(rect.left(), rect.bottom() - 2.0), rect.max),
                0,
                look.accent,
            );
        }
        if tab.marked {
            let m = 8.0;
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(rect.right() - m, rect.top()),
                    pos2(rect.right(), rect.top()),
                    pos2(rect.right(), rect.top() + m),
                ],
                look.dim,
                Stroke::NONE,
            ));
        }
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tab.title,
            font(Size::Small),
            ink(&look, enabled),
        );
        if response.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// The tab strip's height and each tab's room either side of its title.
pub const TAB_HEIGHT: f32 = 24.0;
const TAB_PAD: f32 = 12.0;

/// A text field's bezel around `rect`: the text background inside a one-point edge with
/// rounded corners, and the focus ring while it is typed in.
pub fn field_bezel(painter: &egui::Painter, rect: Rect, size: Size, focused: bool, look: &Look) {
    painter.add(bezel_shapes(rect, size, focused, look));
}

fn bezel_shapes(rect: Rect, size: Size, focused: bool, look: &Look) -> Shape {
    let radius = size.radius();
    let mut shapes = vec![
        Shape::rect_filled(rect, rounded(radius), look.well),
        Shape::rect_stroke(
            rect,
            rounded(radius),
            Stroke::new(1.0, tone(look, if look.dark { 0.04 } else { 0.09 })),
            StrokeKind::Inside,
        ),
    ];
    if focused {
        shapes.push(Shape::rect_stroke(
            rect.expand(1.0),
            rounded(radius + 1.0),
            Stroke::new(2.0, look.focus),
            StrokeKind::Middle,
        ));
    }
    Shape::Vec(shapes)
}

/// A one-line text field as AppKit's: its bezel, the text six points in; `name` is what a
/// screen reader says for it.
pub fn field(
    ui: &mut Ui,
    text: &mut String,
    width: f32,
    size: Size,
    name: &str,
    hint: &str,
) -> Response {
    let look = Look::from(ui);
    let height = size.field_height();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let inner = rect.shrink2(vec2(6.0, (height - size.line()) / 2.0));
    let bezel = ui.painter().add(Shape::Noop);
    let response = ui.put(
        inner,
        egui::TextEdit::singleline(text)
            .frame(egui::Frame::NONE)
            .font(font(size))
            .text_color(ink(&look, ui.is_enabled()))
            .hint_text(egui::RichText::new(hint).color(look.faint))
            .margin(Vec2::ZERO),
    );
    ui.painter()
        .set(bezel, bezel_shapes(rect, size, response.has_focus(), &look));
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, enabled, name));
    response
}

/// AppKit's stepper: two arrows on one face, 20 by 26 points. Returns +1, -1 or 0.
pub fn stepper(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, name: &str) -> i32 {
    let id = ui.make_persistent_id(salt);
    let (rect, _) = ui.allocate_exact_size(vec2(20.0, 26.0), Sense::hover());
    let look = Look::from(ui);
    let enabled = ui.is_enabled();
    let top = Rect::from_min_max(rect.min, pos2(rect.right(), rect.center().y));
    let bottom = Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max);
    let up = ui.interact(top, id.with("up"), Sense::click());
    let down = ui.interact(bottom, id.with("down"), Sense::click());
    up.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, format!("{name} +")));
    down.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, format!("{name} −")));
    let painter = ui.painter();
    let base = if enabled {
        State::Normal
    } else {
        State::Disabled
    };
    painter.rect_filled(rect, rounded(6.0), face(&look, base));
    for (half, response, up_arrow) in [(top, &up, true), (bottom, &down, false)] {
        let corners = if up_arrow {
            CornerRadius {
                nw: 6,
                ne: 6,
                sw: 0,
                se: 0,
            }
        } else {
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 6,
                se: 6,
            }
        };
        if enabled && response.is_pointer_button_down_on() {
            painter.rect_filled(half, corners, tone(&look, 0.09));
        }
        let c = half.center();
        let (w, h) = (5.5, 3.0);
        let tip = if up_arrow {
            c.y - h / 2.0 + 1.0
        } else {
            c.y + h / 2.0 - 1.0
        };
        let ends = if up_arrow { tip + h } else { tip - h };
        painter.add(Shape::line(
            vec![pos2(c.x - w, ends), pos2(c.x, tip), pos2(c.x + w, ends)],
            Stroke::new(1.5, ink(&look, enabled)),
        ));
    }
    painter.line_segment(
        [
            pos2(rect.left() + 3.0, rect.center().y),
            pos2(rect.right() - 3.0, rect.center().y),
        ],
        Stroke::new(1.0, tone(&look, 0.09)),
    );
    if up.clicked() {
        1
    } else if down.clicked() {
        -1
    } else {
        0
    }
}

/// AppKit's slider: a six-point track filled to the value and a capsule knob twenty points
/// wide. Returns the response of the whole; `value` is in 0..=1.
pub fn slider(ui: &mut Ui, value: &mut f32, width: f32, name: &str) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(width, 21.0), Sense::click_and_drag());
    let enabled = ui.is_enabled();
    let knob = vec2(20.0, 16.0);
    let travel = (rect.width() - knob.x).max(1.0);
    if enabled && let Some(at) = response.interact_pointer_pos() {
        let v = ((at.x - rect.left() - knob.x / 2.0) / travel).clamp(0.0, 1.0);
        if (v - *value).abs() > f32::EPSILON {
            *value = v;
            response.mark_changed();
        }
    }
    let shown = *value;
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Slider, enabled, name);
        info.value = Some(f64::from(shown));
        info
    });
    let look = Look::from(ui);
    let painter = ui.painter();
    let track = Rect::from_center_size(rect.center(), vec2(rect.width(), 6.0));
    painter.rect_filled(
        track,
        rounded(3.0),
        tone(&look, if look.dark { 0.1 } else { 0.098 }),
    );
    let x = rect.left() + knob.x / 2.0 + travel * value.clamp(0.0, 1.0);
    let filled = Rect::from_min_max(track.min, pos2(x, track.max.y));
    let fill = if enabled {
        look.accent
    } else {
        tone(&look, 0.2)
    };
    painter.rect_filled(filled, rounded(3.0), fill);
    let k = Rect::from_center_size(pos2(x, rect.center().y), knob);
    painter.rect_filled(
        k,
        rounded(knob.y / 2.0),
        if look.dark {
            Color32::from_gray(221)
        } else {
            Color32::WHITE
        },
    );
    painter.rect_stroke(
        k,
        rounded(knob.y / 2.0),
        Stroke::new(0.5, tone(&look, 0.15)),
        StrokeKind::Outside,
    );
    response
}

/// A disclosure triangle, 13 points square: pointing right when closed, down when open.
pub fn disclosure(ui: &mut Ui, open: bool, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(13.0, 13.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, open, name));
    let look = Look::from(ui);
    let c = rect.center();
    let s = 3.0;
    let points = if open {
        vec![
            pos2(c.x - s, c.y - s / 2.0),
            pos2(c.x, c.y + s / 2.0),
            pos2(c.x + s, c.y - s / 2.0),
        ]
    } else {
        vec![
            pos2(c.x - s / 2.0, c.y - s),
            pos2(c.x + s / 2.0, c.y),
            pos2(c.x - s / 2.0, c.y + s),
        ]
    };
    ui.painter().add(Shape::line(
        points,
        Stroke::new(1.5, if enabled { look.dim } else { look.faint }),
    ));
    response
}

/// A colour well: a capsule face holding a capsule of the colour.
pub fn colour_well(ui: &mut Ui, colour: Color32, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(44.0, 24.0), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::ColorWell, enabled, name));
    let look = Look::from(ui);
    let state = State::of(ui, &response);
    let painter = ui.painter();
    painter.rect_filled(rect, rounded(12.0), face(&look, state));
    let swatch = rect.shrink(3.0);
    painter.rect_filled(swatch, rounded(swatch.height() / 2.0), colour);
    response
}

/// A thin line across `width`, AppKit's separator.
pub fn separator(ui: &mut Ui, width: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    let look = Look::from(ui);
    ui.painter().rect_filled(rect, 0, look.line);
    response
}

/// A table header cell: its title in the small system font, a short line at its right.
pub fn header_cell(painter: &egui::Painter, cell: Rect, title: &str, look: &Look, last: bool) {
    painter.text(
        pos2(cell.left() + 8.0, cell.center().y),
        Align2::LEFT_CENTER,
        title,
        font(Size::Regular),
        look.text,
    );
    if !last {
        painter.line_segment(
            [
                pos2(cell.right() - 0.5, cell.top() + 6.0),
                pos2(cell.right() - 0.5, cell.bottom() - 6.0),
            ],
            Stroke::new(1.0, look.line),
        );
    }
}

/// The height AppKit gives a table header.
pub const HEADER_HEIGHT: f32 = 28.0;

/// A row's background: banded, or the selection in the front window or behind.
pub fn row_fill(look: &Look, index: usize, selected: bool, front: bool) -> Color32 {
    if selected {
        if front {
            look.selection
        } else {
            look.selection_behind
        }
    } else if index % 2 == 1 {
        look.row_alt
    } else {
        look.row
    }
}

/// A split view's divider: a one-point line.
pub fn divider(painter: &egui::Painter, from: Pos2, to: Pos2, look: &Look) {
    painter.line_segment([from, to], Stroke::new(1.0, look.line));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_appkits() {
        assert_eq!(Size::Regular.height(), 24.0);
        assert_eq!(Size::Small.height(), 20.0);
        assert_eq!(Size::Mini.height(), 16.0);
        assert_eq!(Size::Regular.font(), 13.0);
        assert_eq!(Size::Regular.line(), 16.0);
    }

    #[test]
    fn faces_match_the_measured_greys() {
        // Over the dark window (30) the face is 48 and pressed 68; over white 235 and 212.
        let over = |look: &Look, c: Color32| {
            let a = f32::from(c.a()) / 255.0;
            let w = f32::from(look.window.r());
            let s = if look.dark { 255.0 } else { 0.0 };
            (w + (s - w) * a).round()
        };
        let dark = Look::of(true);
        let light = Look::of(false);
        assert!((over(&dark, face(&dark, State::Normal)) - 48.0).abs() <= 1.0);
        assert!((over(&dark, face(&dark, State::Pressed)) - 68.0).abs() <= 1.0);
        assert!((over(&light, face(&light, State::Normal)) - 235.0).abs() <= 1.0);
        assert!((over(&light, face(&light, State::Pressed)) - 212.0).abs() <= 1.0);
        // A chosen segment is its face over the control's: 205 light, 74 dark.
        let both = |look: &Look| {
            let a = f32::from(face(look, State::Normal).a()) / 255.0;
            let b = f32::from(chosen_face(look, State::Normal).a()) / 255.0;
            let alpha = 1.0 - (1.0 - a) * (1.0 - b);
            over(
                look,
                Color32::from_white_alpha((alpha * 255.0).round() as u8),
            )
        };
        assert!((both(&light) - 205.0).abs() <= 1.0);
        assert!((both(&dark) - 74.0).abs() <= 1.0);
    }
}
