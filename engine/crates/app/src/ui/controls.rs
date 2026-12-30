// SPDX-License-Identifier: GPL-3.0-or-later
//! Controls drawn as the macOS app's AppKit controls draw: the same sizes, insets, corner radii,
//! faces and focus ring, in both appearances. The numbers are AppKit's own, read from its
//! controls (their fitting sizes, and pictures of each state at two pixels a point).
//!
//! A face is AppKit's: the text colour's white (dark) or black (light) at a small alpha over the
//! window, darker pressed and half as strong while disabled. A ticked box, a chosen radio button
//! and the default button take the accent colour, as in the front window.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Role, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::menu_highlight;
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
            Self::Small => 21.0,
            Self::Mini => 18.0,
        }
    }
    /// A tick's or radio button's height with its title.
    pub fn check(self) -> f32 {
        self.mark().max(self.line())
    }
    /// A check box or radio button's side.
    pub fn mark(self) -> f32 {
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
        } else if response.is_pointer_button_down_on()
            // Slid off it, a button lets go of its pressed face, as AppKit's: let go there it does
            // nothing. What can be dragged keeps it.
            && (response.sense.senses_drag() || response.contains_pointer())
        {
            Self::Pressed
        } else if response.hovered() {
            Self::Hovered
        } else {
            Self::Normal
        }
    }
}

/// A part of `ui` whose controls are known by `key`, not by how many were drawn before them. For
/// a row of a list that can change while the button is down: egui gives a press to the control of
/// its id, and by place alone that is another row's once a row above it has gone.
pub fn keyed(ui: &mut Ui, key: impl std::hash::Hash + std::fmt::Debug) -> Ui {
    let id = ui.scope_id().with(("keyed", key));
    let room = ui.max_rect();
    ui.new_child(egui::UiBuilder::new().scope_id(id).max_rect(room))
}

/// Whether the control in `rect` that has the keys, if one does, got them in this pass and by no
/// press: Tab came to it, so it is to be brought into view.
pub fn tabbed_into(ui: &Ui, rect: Rect) -> bool {
    focus_in(ui, rect).is_some_and(|r| r.gained_focus())
        && !ui.input(|i| i.pointer.any_down() || i.pointer.any_released())
}

/// The control in `rect` that has the keys.
pub fn focus_in(ui: &Ui, rect: Rect) -> Option<Response> {
    let id = ui.memory(|m| m.focused())?;
    let has = ui.ctx().read_response(id)?;
    rect.contains(has.rect.center()).then_some(has)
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

/// The painter a control draws with. A disabled `Ui` fades everything in it by half; AppKit
/// draws a disabled control with its own colours instead, which these controls choose, so the
/// fade is taken off again.
pub(super) fn crisp(ui: &Ui) -> egui::Painter {
    let mut painter = ui.painter().clone();
    if !ui.is_enabled() {
        let fade = ui.visuals().disabled_alpha();
        if fade > 0.0 {
            painter.set_opacity((painter.opacity() / fade).min(1.0));
        }
    }
    painter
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
            State::Disabled => 0.068,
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
    /// A flat square with a thin edge (`smallSquare`), as a matrix's mute and solo.
    SmallSquare,
    /// A round button with a question mark (`helpButton`); its content is only its name.
    Help,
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
    tint: Option<Color32>,
    crossed: bool,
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
            tint: None,
            crossed: false,
        }
    }
    /// Switched off: a cross before the title and a red outline.
    pub const fn crossed(mut self, crossed: bool) -> Self {
        self.crossed = crossed;
        self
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
    /// The colour an icon is drawn in, as a button's `contentTintColor` gives it; a disabled
    /// button draws it faded.
    pub fn tint(mut self, tint: Color32) -> Self {
        self.tint = Some(tint);
        self
    }

    /// AppKit's fitting size.
    pub fn fitting(&self, ui: &Ui) -> Vec2 {
        let s = self.size;
        let (pad, height) = match self.bezel {
            Bezel::Push | Bezel::RoundRect | Bezel::Square => (s.pad(), s.height()),
            Bezel::SmallSquare => (4.0, s.height() - 4.0),
            Bezel::Help => return vec2(HELP_SIDE, HELP_SIDE),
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
        let painter = &crisp(ui);
        let mut state = State::of(ui, response);
        // A textured toggle that is on keeps its own look; others are drawn pressed in.
        let textured_on = self.bezel == Bezel::Textured && self.on && state != State::Pressed;
        if self.on && state != State::Disabled && self.bezel != Bezel::Textured {
            state = State::Pressed;
        }
        if self.bezel == Bezel::Help {
            return help_mark(painter, rect, state, &look, ringed(ui, response));
        }
        let radius = match self.bezel {
            Bezel::SmallSquare => 0.0,
            Bezel::Inline => rect.height() / 2.0,
            Bezel::Textured => TEXTURED_RADIUS,
            _ => self.size.radius().min(rect.height() / 2.0),
        };
        let accent = self.default && state != State::Disabled;
        let fill = match self.bezel {
            Bezel::Borderless => None,
            Bezel::Textured if textured_on => Some(tone(&look, TEXTURED_EDGE)),
            Bezel::Textured => (state == State::Pressed).then(|| tone(&look, 0.1)),
            _ if accent => Some(if state == State::Pressed {
                look.accent.gamma_multiply(0.8)
            } else {
                look.accent
            }),
            // Measured: a flat face a step off the window, under an edge of the tertiary colour.
            Bezel::SmallSquare => Some(match (state, look.dark) {
                (State::Pressed, true) => tone(&look, 0.45),
                (State::Pressed, false) => tone(&look, 0.17),
                (_, true) => tone(&look, 0.133),
                (_, false) => tone(&look, 0.031),
            }),
            _ => Some(face(&look, state)),
        };
        if let Some(fill) = fill {
            painter.rect_filled(rect, rounded(radius), fill);
        }
        if self.bezel == Bezel::SmallSquare {
            let edge = tone(&look, if look.dark { 0.24 } else { 0.28 });
            painter.rect_stroke(rect, 0, Stroke::new(1.0, edge), StrokeKind::Inside);
        }
        if self.bezel == Bezel::Textured && state != State::Pressed {
            // Measured: no face, a one-point edge a step off the window, enabled or not.
            let edge = tone(&look, TEXTURED_EDGE);
            painter.rect_stroke(
                rect,
                rounded(radius),
                Stroke::new(1.0, edge),
                StrokeKind::Inside,
            );
        }
        if ringed(ui, response) {
            focus_ring(painter, rect, radius, &look);
        }
        let colour = if accent {
            Color32::WHITE
        } else if self.bezel == Bezel::SmallSquare && state != State::Disabled {
            look.label
        } else if self.bezel == Bezel::Borderless && state == State::Pressed {
            look.dim
        } else {
            ink(&look, state != State::Disabled)
        };
        let mut titled = rect;
        if self.crossed {
            let edge = Stroke::new(1.5, look.red);
            painter.rect_stroke(rect, rounded(5.0), edge, StrokeKind::Inside);
            // The cross and the title are centred together, 4 points apart.
            let arm = 3.5;
            let title = match self.content {
                Content::Text(text) => text_width(ui, text, self.size),
                Content::Icon(..) => 0.0,
            };
            let left = (rect.width() - title - 13.0) / 2.0;
            let at = pos2(rect.left() + left.max(4.0) + 4.5, rect.center().y);
            for way in [vec2(arm, arm), vec2(arm, -arm)] {
                painter.line_segment([at - way, at + way], Stroke::new(1.25, colour));
            }
            titled.min.x += 13.0;
        }
        match self.content {
            Content::Text(text) => {
                let rect = titled;
                let galley = painter.layout_no_wrap(text.to_owned(), font(self.size), colour);
                let inner = rect.shrink2(vec2(self.size.pad().min(rect.width() / 4.0), 0.0));
                // As AppKit's, a title wider than its room runs nearer the edges before it is cut.
                let galley = if galley.size().x > inner.width().max(rect.width() - 8.0) {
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
                // A textured button draws its picture in the accent colour unless told another.
                let tint = self
                    .tint
                    .or((self.bezel == Bezel::Textured).then_some(look.accent));
                let colour = match tint {
                    Some(tint) if state == State::Disabled => tint.gamma_multiply(TEXTURED_DIM),
                    Some(tint) => tint,
                    None => colour,
                };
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

/// A textured button's corners, its edge's strength and how far a disabled one's tinted
/// picture fades, measured from AppKit's.
const TEXTURED_RADIUS: f32 = 5.0;
const TEXTURED_EDGE: f32 = 0.047;
const TEXTURED_DIM: f32 = 0.4;

/// A help button's side: AppKit's round bezel.
const HELP_SIDE: f32 = 24.0;

/// The help button's round face and its question mark, drawn in the face's middle.
fn help_mark(painter: &egui::Painter, rect: Rect, state: State, look: &Look, ring: bool) {
    let side = rect.width().min(rect.height());
    let centre = rect.center();
    painter.circle_filled(centre, side / 2.0, face(look, state));
    if ring {
        focus_ring(
            painter,
            Rect::from_center_size(centre, vec2(side, side)),
            side / 2.0,
            look,
        );
    }
    painter.text(
        centre,
        Align2::CENTER_CENTER,
        "?",
        FontId::proportional(17.0),
        ink(look, state != State::Disabled),
    );
}

/// A label's height in `font`, as AppKit's: a little taller than egui's line.
pub fn label_line(font: &FontId) -> f32 {
    (font.size * 1.21).ceil()
}

/// A label as an `NSTextField` label: `text` in `font` and `colour`, as wide as the text, which
/// starts on the label's left edge as Auto Layout places it, cut at its tail with an ellipsis
/// where `width` is less.
pub fn label(
    ui: &mut Ui,
    text: &str,
    font: FontId,
    colour: Color32,
    width: Option<f32>,
) -> Response {
    let painter = crisp(ui);
    let whole = painter.layout_no_wrap(text.to_owned(), font.clone(), colour);
    let natural = whole.size().x.ceil();
    let frame = width.unwrap_or(natural);
    let high = label_line(&font);
    let (rect, response) = ui.allocate_exact_size(vec2(frame, high), Sense::hover());
    let room = frame.max(0.0);
    let galley = if whole.size().x > room {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, colour);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        painter.layout_job(job)
    } else {
        whole
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        let top = rect.center().y - galley.size().y / 2.0;
        painter.galley(pos2(rect.left(), top), galley, colour);
    }
    response
}

/// A push button with a title, at the regular size.
pub fn push(ui: &mut Ui, text: &str) -> Response {
    Button::new(text).show(ui)
}

/// The width `text` takes in the system font at `size`.
pub fn text_width(ui: &Ui, text: &str, size: Size) -> f32 {
    crisp(ui)
        .layout_no_wrap(text.to_owned(), font(size), Color32::WHITE)
        .size()
        .x
}

/// The scroll areas of `ui` get AppKit's legacy scroller: 15 points across beside what scrolls, its knob
/// drawn as long as there is more than fits, the pointer over it or not.
pub fn legacy_scroller(ui: &mut Ui, look: &Look) {
    ui.spacing_mut().scroll = egui::style::ScrollStyle {
        bar_width: 8.0,
        bar_inner_margin: 4.0,
        bar_outer_margin: 3.0,
        foreground_color: true,
        dormant_handle_opacity: 1.0,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        fade: egui::style::ScrollFadeStyle {
            strength: 0.0,
            ..Default::default()
        },
        ..egui::style::ScrollStyle::solid()
    };
    // AppKit's grey knob in each appearance; the scroll area draws it in the widgets' ink.
    let knob = Color32::from_gray(if look.dark { 149 } else { 124 });
    let widgets = &mut ui.visuals_mut().widgets;
    for widget in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        widget.fg_stroke.color = knob;
    }
}

/// `text`, or its start and end with an ellipsis between, as wide as `width` at most, so names
/// that differ only at the end still read apart.
pub fn middle_cut(painter: &egui::Painter, text: &str, width: f32, font: &FontId) -> String {
    let w = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if w(text) <= width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len().saturating_sub(1);
    while keep > 0 {
        let head = keep - keep / 2;
        let tail = keep - head;
        let candidate: String = chars
            .iter()
            .take(head)
            .chain(std::iter::once(&'\u{2026}'))
            .chain(chars.iter().skip(chars.len() - tail))
            .collect();
        if w(&candidate) <= width {
            return candidate;
        }
        keep -= 1;
    }
    "\u{2026}".to_owned()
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
    crisp(ui).layout_job(job)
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
        let side = size.mark();
        let r = Rect::from_min_size(
            pos2(response.rect.left(), response.rect.center().y - side / 2.0),
            vec2(side, side),
        );
        draw_check(ui, r, tick, &response);
    }
    response
}

/// The box of a check box in `r`.
fn draw_check(ui: &Ui, r: Rect, tick: Tick, response: &Response) {
    let look = Look::from(ui);
    let state = State::of(ui, response);
    let side = r.width();
    let painter = &crisp(ui);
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
    if ringed(ui, response) {
        focus_ring(painter, r, radius, &look);
    }
}

/// A check box whose box follows its title, as AppKit's with its picture at the right; a click
/// is the caller's to act on.
pub fn check_trailing(ui: &mut Ui, tick: Tick, text: &str, size: Size) -> Response {
    let side = size.mark();
    let title = text_width(ui, text, size).ceil();
    let room = vec2(title + size.mark_gap() + side, side.max(size.line()));
    let (rect, response) = ui.allocate_exact_size(room, Sense::click());
    let enabled = ui.is_enabled();
    let on = tick != Tick::Off;
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, on, text));
    if ui.is_rect_visible(rect) {
        let look = Look::from(ui);
        let at = pos2(rect.left(), rect.center().y);
        let ink = ink(&look, enabled);
        crisp(ui).text(at, Align2::LEFT_CENTER, text, font(size), ink);
        let top = pos2(rect.right() - side, rect.center().y - side / 2.0);
        let mark = Rect::from_min_size(top, vec2(side, side));
        draw_check(ui, mark, tick, &response);
    }
    response
}

/// A radio button with its title; the caller acts on a click.
pub fn radio(ui: &mut Ui, on: bool, text: &str) -> Response {
    radio_sized(ui, on, text, Size::Regular, Size::Regular)
}

/// A radio button of control size `size` with its title in `title`'s font: AppKit lets a
/// regular button take the small font, as the macOS app's Timecode tab does.
pub fn radio_sized(ui: &mut Ui, on: bool, text: &str, size: Size, title: Size) -> Response {
    let response = mark_and_title_in(ui, text, size, title, Role::RadioButton, on);
    if ui.is_rect_visible(response.rect) {
        let look = Look::from(ui);
        let state = State::of(ui, &response);
        let side = size.mark();
        let centre = pos2(response.rect.left() + side / 2.0, response.rect.center().y);
        let painter = &crisp(ui);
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
    mark_and_title_in(ui, text, size, size, role, on)
}

/// The room a mark's title keeps to: in less it is drawn whole, not as a mere ellipsis.
const LEAST_TITLE: f32 = 40.0;

/// As [`mark_and_title`], the title in `title`'s font. AppKit keeps a regular mark's gap
/// for a smaller title.
fn mark_and_title_in(
    ui: &mut Ui,
    text: &str,
    size: Size,
    title_size: Size,
    role: Role,
    on: bool,
) -> Response {
    let title = if text.is_empty() {
        0.0
    } else {
        size.mark_gap() + text_width(ui, text, title_size).ceil()
    };
    // A title too long for its room ends in an ellipsis rather than at the edge.
    let room = ui.available_width() - size.mark();
    let cut = title > room + 1.0 && room > LEAST_TITLE;
    let title = if cut { room } else { title };
    let height = size.mark().max(title_size.line());
    let (rect, response) =
        ui.allocate_exact_size(vec2(size.mark() + title, height), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(role, enabled, on, text));
    if !text.is_empty() && ui.is_rect_visible(rect) {
        let look = Look::from(ui);
        let left = rect.left() + size.mark() + size.mark_gap();
        let ink = ink(&look, enabled);
        if cut {
            let galley = truncated(ui, text, title_size, title - size.mark_gap(), ink);
            let top = rect.center().y - galley.size().y / 2.0;
            crisp(ui).galley(pos2(left, top), galley, ink);
        } else {
            let at = pos2(left, rect.center().y);
            crisp(ui).text(at, Align2::LEFT_CENTER, text, font(title_size), ink);
        }
    }
    response
}

/// Sets a menu's rows as AppKit draws them: 21 points apart, so that a long one fits the least
/// window, and blue under the pointer or the keys alone. Called first in the menu.
pub fn menu_rows(ui: &mut Ui) {
    let look = Look::from(ui);
    let spacing = ui.spacing_mut();
    spacing.item_spacing.y = 0.0;
    spacing.interact_size.y = 21.0;
    spacing.button_padding = vec2(8.0, 2.5);
    let widgets = &mut ui.visuals_mut().widgets;
    for row in [&mut widgets.hovered, &mut widgets.active] {
        row.bg_fill = look.selection;
        row.weak_bg_fill = look.selection;
        row.fg_stroke.color = look.on_selection;
    }
    // The item whose submenu is open, with the pointer or the keys in that.
    widgets.open.bg_fill = look.selection_behind;
    widgets.open.weak_bg_fill = look.selection_behind;
}

/// An item of a menu, before it is added to one: a column for its mark, which every menu has as
/// AppKit's do, so all names start at one place; its words; and its keys at the right.
pub struct MenuItem<'a> {
    /// None: an item that is never marked.
    mark: Option<Tick>,
    words: eframe::egui::Atoms<'a>,
    keys: String,
    opens: bool,
}

/// An item that is never marked.
pub fn menu_item<'a>(words: impl eframe::egui::IntoAtoms<'a>) -> MenuItem<'a> {
    MenuItem {
        mark: None,
        words: words.into_atoms(),
        keys: String::new(),
        opens: false,
    }
}

impl MenuItem<'_> {
    /// Marked with a tick for all, a dash for some, or not now.
    pub fn mark(mut self, mark: Tick) -> Self {
        self.mark = Some(mark);
        self
    }

    pub fn keys(mut self, keys: String) -> Self {
        self.keys = keys;
        self
    }

    /// With the arrow of an item that opens a submenu.
    fn opens(mut self) -> Self {
        self.opens = true;
        self
    }
}

impl egui::Widget for MenuItem<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        use eframe::egui::containers::menu::SubMenuButton;
        use eframe::egui::{Button, RichText, accesskit};
        let Self {
            mark,
            words,
            keys,
            opens,
        } = self;
        let mut said = words.text().unwrap_or_default().into_owned();
        let mut atoms = words;
        atoms.push_left(mark_atom(mark.unwrap_or(Tick::Off)));
        let mut button = Button::new(atoms);
        let enabled = ui.is_enabled();
        // One row of the menus is blue, whatever the pointer rests on and the keys are at.
        let lit = enabled && menu_highlight::is_lit(ui.ctx(), ui.next_auto_id());
        if !keys.is_empty() {
            said = format!("{said} {keys}");
            // Quieter than the name, but on the blue row as white.
            let keys = RichText::new(keys);
            button = button.right_text(if lit {
                keys.color(Look::from(ui).on_selection)
            } else {
                keys.weak()
            });
        }
        if opens {
            button = button.right_text(SubMenuButton::arrow_atom(None));
        }
        let resting = ui.visuals().widgets.clone();
        let widgets = &mut ui.visuals_mut().widgets;
        let face = if lit {
            resting.hovered
        } else {
            resting.inactive
        };
        (widgets.inactive, widgets.hovered, widgets.active) = (face, face, face);
        let response = ui.add(button);
        ui.visuals_mut().widgets = resting;
        response.widget_info(|| match mark {
            None => WidgetInfo::labeled(Role::Button, enabled, &said),
            Some(mark) => WidgetInfo::selected(Role::Button, enabled, mark == Tick::On, &said),
        });
        if mark == Some(Tick::Mixed) {
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_toggled(accesskit::Toggled::Mixed);
            });
        }
        response
    }
}

/// An item of a pop-up's menu, with a tick by the one that is chosen now.
pub fn menu_choice<'a>(ui: &mut Ui, on: bool, words: impl eframe::egui::IntoAtoms<'a>) -> Response {
    let mark = if on { Tick::On } else { Tick::Off };
    let response = ui.add(menu_item(words).mark(mark));
    // Chosen by a key too, which closes no menu of itself.
    if response.clicked() {
        ui.close();
    }
    response
}

/// A small window under the button that opened it, with fields or a picture in it: a pop-up, but
/// no menu, so the panic and GO keys go past it.
pub fn popover(button: &Response) -> eframe::egui::Popup<'_> {
    let id = eframe::egui::Popup::default_response_id(button);
    button.ctx.data_mut(|data| {
        let known: &mut Vec<eframe::egui::Id> = data.get_temp_mut_or_default(popovers());
        if !known.contains(&id) {
            known.push(id);
        }
    });
    let popup = eframe::egui::Popup::from_toggle_button_response(button);
    popup.close_behavior(eframe::egui::PopupCloseBehavior::CloseOnClickOutside)
}

fn popovers() -> eframe::egui::Id {
    eframe::egui::Id::unique("popovers")
}

/// Whether a menu, and not a popover, is open in the window being drawn.
pub fn menu_shown(ctx: &eframe::egui::Context) -> bool {
    use eframe::egui::{Id, Popup};
    if !Popup::is_any_open(ctx) {
        return false;
    }
    let known = ctx.data(|data| data.get_temp::<Vec<Id>>(popovers()));
    !known.is_some_and(|ids| ids.iter().any(|id| Popup::is_id_open(ctx, *id)))
}

/// Whether the workspace being drawn has a question or sheet up, noted before its windows are.
pub fn set_asking(ctx: &eframe::egui::Context, asking: bool) {
    ctx.data_mut(|d| d.insert_temp(asking_id(), asking));
}

pub fn asking(ctx: &eframe::egui::Context) -> bool {
    ctx.data(|d| d.get_temp(asking_id())).unwrap_or(false)
}

fn asking_id() -> eframe::egui::Id {
    eframe::egui::Id::unique("asking")
}

/// Whether the keys are a question's or an open menu's: what is drawn under it takes none, though
/// it has them again after.
pub fn keys_elsewhere(ctx: &eframe::egui::Context) -> bool {
    asking(ctx) || menu_open(ctx)
}

/// Whether a menu is open in the window being drawn: the menu bar's, a row's or tile's, a
/// pop-up's. Its keys are its own, Esc included, as while macOS tracks a menu: none of them
/// reaches the app. One whose window was left for another closes, as on the Mac: still open on
/// the way back it would hold the GO key. The pass that brings the leaving may bring the menu's
/// last keys too, so it closes in the next one.
pub fn menu_open(ctx: &eframe::egui::Context) -> bool {
    use eframe::egui::{Event, Id, Popup};
    if !menu_shown(ctx) {
        return false;
    }
    let (leaving, left) = ctx.input(|i| {
        let told = |focused| i.events.contains(&Event::WindowFocused(focused));
        (told(false), !i.focused || told(true))
    });
    if leaving {
        ctx.request_repaint();
        return true;
    }
    if left {
        // `Popup::close_all` closes those of the other windows too: this one's only, by opening
        // none in its place.
        let none = Id::unique("no-menu");
        Popup::open_id(ctx, none);
        Popup::close_id(ctx, none);
    }
    !left
}

/// The line between two groups of a menu's items.
pub fn menu_separator(ui: &mut Ui) {
    ui.add(eframe::egui::Separator::default().spacing(9.0));
}

/// The column of a menu's marks: with the gap after it, names start 26 points in from the menu's
/// edge, as AppKit's.
const MENU_MARK: Vec2 = vec2(8.0, 10.0);
/// How far left of that column's middle AppKit puts the middle of a mark.
const MARK_LEFT: f32 = 4.5;

/// The mark drawn in its column, in the colour of the item's words.
fn mark_atom(mark: Tick) -> eframe::egui::Atom<'static> {
    eframe::egui::Atom::paint(MENU_MARK, move |ui, at| {
        let centre = at.rect.center() - vec2(MARK_LEFT, 0.0);
        let stroke = Stroke::new(1.5, at.fallback_text_color);
        let p = |x: f32, y: f32| centre + vec2(x, y);
        match mark {
            Tick::Off => {}
            Tick::On => {
                let line = vec![p(-4.2, 0.6), p(-1.4, 4.2), p(4.2, -4.4)];
                ui.painter().add(Shape::line(line, stroke));
            }
            Tick::Mixed => {
                ui.painter()
                    .line_segment([p(-4.0, 0.0), p(4.0, 0.0)], stroke);
            }
        }
    })
}

/// An item of a menu that opens a submenu, as AppKit's: the submenu is anchored at the item's
/// right end, so where the screen has no room right of a wide menu it opens over the menu's right
/// side at the item, not over the menu's other items at its left.
pub fn submenu<'a, R>(
    ui: &mut Ui,
    text: impl eframe::egui::IntoAtoms<'a>,
    content: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    use eframe::egui::containers::menu::{MenuState, SubMenu};
    let id = SubMenu::id_from_widget_id(ui.next_auto_id());
    let open = MenuState::from_ui(ui, |state, _| state.open_item == Some(id));
    let resting = ui.visuals().widgets.inactive;
    if open {
        ui.visuals_mut().widgets.inactive = ui.visuals().widgets.open;
    }
    let response = ui.add(menu_item(text).opens());
    ui.visuals_mut().widgets.inactive = resting;
    let mut anchor = response.clone();
    let rect = response.interact_rect;
    anchor.interact_rect = Rect::from_min_max(pos2(rect.right() - 1.0, rect.top()), rect.max);
    // The pointer resting on it opens it no more once the keys have gone to another item.
    if menu_highlight::is_by_keys(ui.ctx()) {
        anchor.rect = Rect::NOTHING;
    }
    let shown = SubMenu::new().show(ui, &anchor, |ui| {
        menu_rows(ui);
        content(ui)
    });
    shown.map(|r| r.inner)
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
    popup_titled(ui, chosen, width, (size, size), pulls_down, menu)
}

/// The width AppKit gives a pop-up: its widest title's.
pub fn popup_width<T: AsRef<str>>(ui: &Ui, titles: &[T], size: Size) -> f32 {
    let (left, right) = size.popup_insets();
    let widest = titles
        .iter()
        .map(|t| text_width(ui, t.as_ref(), size).ceil())
        .fold(0.0, f32::max);
    widest + left + right
}

/// As [`popup`], its words in the font of the second size: a small pop-up in a table keeps the
/// rows' font.
pub fn popup_titled<R>(
    ui: &mut Ui,
    chosen: &str,
    width: Option<f32>,
    (size, title): (Size, Size),
    pulls_down: bool,
    menu: impl FnOnce(&mut Ui) -> R,
) -> (Response, Option<R>) {
    let (left, right) = size.popup_insets();
    let want = width.unwrap_or_else(|| text_width(ui, chosen, title).ceil() + left + right);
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
        let painter = &crisp(ui);
        let radius = size.radius();
        painter.rect_filled(rect, rounded(radius), face(&look, state));
        if ringed(ui, &response) {
            focus_ring(painter, rect, radius, &look);
        }
        let colour = ink(&look, state != State::Disabled);
        let text_room = (rect.width() - left - right + 8.0).max(0.0);
        let galley = truncated(ui, chosen, title, text_room, colour);
        painter.galley(
            pos2(rect.left() + left, rect.center().y - galley.size().y / 2.0).round(),
            galley,
            colour,
        );
        chevrons(painter, rect, size, pulls_down, colour);
    }
    let shown = egui::Popup::menu(&response)
        .gap(2.0)
        .show(|ui| {
            menu_rows(ui);
            // A pop-up's menu is as wide as it, inside the menu's own margins.
            if !pulls_down {
                ui.set_min_width(rect.width() - 12.0);
            }
            menu(ui)
        })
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
    /// What a screen reader calls it, when not its words.
    pub name: Option<&'a str>,
}

impl<'a> Segment<'a> {
    pub fn text(text: &'a str) -> Self {
        Self {
            content: Content::Text(text),
            enabled: true,
            name: None,
        }
    }
    /// Words shown, and a fuller name a screen reader says, as a segment the control's own label
    /// explains.
    pub fn named(text: &'a str, name: &'a str) -> Self {
        Self {
            name: Some(name),
            ..Self::text(text)
        }
    }
    pub fn icon(drawing: &'static str, name: &'a str) -> Self {
        Self {
            content: Content::Icon(drawing, name),
            enabled: true,
            name: None,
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
    let widths: Vec<f32> = parts
        .iter()
        .map(|part| width.unwrap_or_else(|| segment_fit(ui, part, size)))
        .collect();
    segments_at(ui, salt, parts, chosen, size, &widths, None)
}

/// [`segments`] whose buttons can also be picked up: the pressed one, and each button's response,
/// which senses a drag.
pub fn segments_dragging(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    parts: &[Segment<'_>],
    size: Size,
    width: f32,
) -> (Option<usize>, Vec<Response>) {
    let widths = vec![width; parts.len()];
    let mut responses = Vec::new();
    let clicked = segments_at(ui, salt, parts, None, size, &widths, Some(&mut responses));
    (clicked, responses)
}

/// A segment's fitting width: its title or icon and the room each side.
pub fn segment_fit(ui: &Ui, part: &Segment<'_>, size: Size) -> f32 {
    let pad = size.segment_pad();
    match part.content {
        Content::Text(text) => text_width(ui, text, size).ceil() + 2.0 * pad,
        Content::Icon(..) => size.line() + 2.0 * pad,
    }
}

/// [`segments`] with each segment's width given.
fn segments_at(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    parts: &[Segment<'_>],
    chosen: Option<usize>,
    size: Size,
    widths: &[f32],
    mut drags: Option<&mut Vec<Response>>,
) -> Option<usize> {
    let id = ui.make_persistent_id(salt);
    let total = widths.iter().sum::<f32>() + parts.len().saturating_sub(1) as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(total, size.height()), Sense::hover());
    let look = Look::from(ui);
    let radius = size.radius();
    let enabled = ui.is_enabled();
    // A disabled segmented control keeps its face; only its words and chosen segment dim.
    crisp(ui).rect_filled(rect, rounded(radius), face(&look, State::Normal));
    let mut clicked = None;
    let mut x = rect.left();
    for (i, (part, w)) in parts.iter().zip(widths).enumerate() {
        let cell = Rect::from_min_size(pos2(x, rect.top()), vec2(*w, rect.height()));
        let live = enabled && part.enabled;
        let sense = match (live, drags.is_some()) {
            (false, _) => Sense::hover(),
            (true, false) => Sense::click(),
            (true, true) => Sense::click_and_drag(),
        };
        let response = ui.interact(cell, id.with(i), sense);
        if let Some(all) = drags.as_deref_mut() {
            all.push(response.clone());
        }
        let name = part.name.unwrap_or(match part.content {
            Content::Text(text) | Content::Icon(_, text) => text,
        });
        let is_chosen = chosen == Some(i);
        response.widget_info(|| {
            if chosen.is_some() {
                WidgetInfo::selected(Role::Tab, live, is_chosen, name)
            } else {
                WidgetInfo::labeled(Role::Button, live, name)
            }
        });
        // A button picked up is let go of its pressed face, as the Mac's is.
        let carried = drags.is_some() && ui.input(|i| i.pointer.is_decidedly_dragging());
        let state = if !live {
            State::Disabled
        } else if carried {
            State::Normal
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
            crisp(ui).rect_filled(cell, corners, chosen_face(&look, state));
        } else if state == State::Pressed {
            crisp(ui).rect_filled(cell, corners, tone(&look, 0.1));
        }
        if i + 1 < parts.len() && chosen != Some(i) && chosen != Some(i + 1) {
            let line_x = cell.right() + 0.5;
            crisp(ui).line_segment(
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
                crisp(ui).text(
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
                    &crisp(ui),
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
    /// It cannot be chosen now: its title is drawn faint.
    pub off: bool,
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
        let enabled = enabled && !tab.off;
        let sense = if tab.off {
            Sense::hover()
        } else {
            Sense::click()
        };
        let response = ui.interact(rect, id.with(i), sense);
        let is_chosen = chosen == Some(i);
        response.widget_info(|| WidgetInfo::selected(Role::Tab, enabled, is_chosen, tab.title));
        let painter = &crisp(ui);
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
    field_aligned(ui, text, width, size, name, hint, egui::Align::Min)
}

/// [`field`] with its text at `align`.
pub fn field_aligned(
    ui: &mut Ui,
    text: &mut String,
    width: f32,
    size: Size,
    name: &str,
    hint: &str,
    align: egui::Align,
) -> Response {
    let look = Look::from(ui);
    let height = size.field_height();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let inner = rect.shrink2(vec2(6.0, (height - size.line()) / 2.0));
    let bezel = crisp(ui).add(Shape::Noop);
    let response = ui.put(
        inner,
        egui::TextEdit::singleline(text)
            .frame(egui::Frame::NONE)
            .font(font(size))
            .text_color(ink(&look, ui.is_enabled()))
            .hint_text(egui::RichText::new(hint).color(look.dim))
            .align(egui::Align2([align, egui::Align::Min]))
            .margin(Vec2::ZERO),
    );
    super::cue_list::select_on_tab(&response);
    crisp(ui).set(bezel, bezel_shapes(rect, size, response.has_focus(), &look));
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, enabled, name));
    response
}

/// A search field as AppKit's: a capsule edge round no face, a magnifier, the words after it.
/// Its height is the capsule's, two points over a text field's.
pub fn search(
    ui: &mut Ui,
    text: &mut String,
    width: f32,
    size: Size,
    name: &str,
    hint: &str,
) -> Response {
    let look = Look::from(ui);
    let height = size.field_height() + 2.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let scale = size.font() / 13.0;
    let text_left = 25.5 * scale;
    // With words in it, a cross in a disc at the right end empties it.
    let cross = Rect::from_center_size(
        pos2(rect.right() - 11.5 * scale, rect.center().y),
        Vec2::splat(13.0 * scale),
    );
    let inner = Rect::from_min_max(
        pos2(rect.left() + text_left, rect.center().y - size.line() / 2.0),
        pos2(cross.left() - 2.0, rect.center().y + size.line() / 2.0),
    );
    let mut response = ui.put(
        inner,
        egui::TextEdit::singleline(text)
            .frame(egui::Frame::NONE)
            .font(font(size))
            .text_color(ink(&look, ui.is_enabled()))
            .hint_text(egui::RichText::new(hint).color(look.dim))
            .margin(Vec2::ZERO),
    );
    super::cue_list::select_on_tab(&response);
    if !text.is_empty() {
        let clear = ui.interact(cross, response.id.with("clear"), Sense::click());
        let enabled = ui.is_enabled();
        clear.widget_info(|| {
            WidgetInfo::labeled(Role::Button, enabled, crate::strings::SEARCH_CLEAR)
        });
        let painter = &crisp(ui);
        painter.circle_filled(cross.center(), cross.width() / 2.0, look.dim);
        let arm = cross.width() * 0.19;
        let ink = Stroke::new(1.3 * scale, look.window);
        for (dx, dy) in [(1.0, 1.0), (1.0, -1.0)] {
            let to = vec2(dx, dy) * arm;
            painter.line_segment([cross.center() - to, cross.center() + to], ink);
        }
        if clear.clicked() {
            text.clear();
            response.mark_changed();
            response.request_focus();
        }
    }
    let painter = &crisp(ui);
    let edge = tone(&look, if look.dark { 0.084 } else { 0.09 });
    painter.rect_stroke(
        rect,
        rounded(height / 2.0),
        Stroke::new(1.0, edge),
        StrokeKind::Inside,
    );
    if response.has_focus() {
        focus_ring(painter, rect, height / 2.0, &look);
    }
    // The magnifier: a ring and its handle, eight points in.
    let glass = 11.5 * scale;
    let at = Rect::from_min_size(
        pos2(rect.left() + 8.0 * scale, rect.center().y - glass / 2.0),
        vec2(glass, glass),
    );
    let ring_r = glass * 0.36;
    let centre = at.min + vec2(ring_r + 0.75, ring_r + 0.75);
    let stroke = Stroke::new(1.3 * scale, look.dim);
    painter.circle_stroke(centre, ring_r, stroke);
    let d = std::f32::consts::FRAC_1_SQRT_2;
    painter.line_segment(
        [centre + vec2(d, d) * ring_r, at.max - vec2(0.75, 0.75)],
        Stroke::new(1.6 * scale, look.dim),
    );
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::SearchInput, enabled, name));
    response
}

/// AppKit's small spinner (16 points): eight spokes, the brightest turning once a second.
/// `turning` false draws it standing still.
pub fn spinner(ui: &mut Ui, name: &str, turning: bool) -> Response {
    let side = 16.0;
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, name));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let look = Look::from(ui);
    // Measured from AppKit's still spinner, clockwise from the top: the same in both looks.
    const ALPHAS: [f32; 8] = [0.28, 0.03, 0.07, 0.12, 0.15, 0.15, 0.21, 0.29];
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let step = if turning {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(125));
        (ui.input(|i| i.time) * 8.0) as usize % 8
    } else {
        0
    };
    let painter = &crisp(ui);
    let centre = rect.center();
    for (i, alpha) in ALPHAS.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let angle = std::f32::consts::TAU * ((i + step) % 8) as f32 / 8.0;
        let dir = vec2(angle.sin(), -angle.cos());
        painter.line_segment(
            [centre + dir * 4.1, centre + dir * 7.0],
            Stroke::new(1.9, tone(&look, *alpha)),
        );
    }
    response
}

/// What a path item's icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathIcon {
    Folder,
    Drive,
    File,
    /// The ellipsis standing for folders left out: no icon.
    None,
}

/// One item of a path: its icon and title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathItem {
    pub icon: PathIcon,
    pub title: String,
}

/// The longest title a path item shows; a longer one is cut in its middle, its extension kept.
const PATH_TITLE_MOST: usize = 20;

/// `title` cut in its middle to [`PATH_TITLE_MOST`] characters, its extension (up to eight
/// letters) kept, as the macOS app shortens a path item.
pub fn path_title(title: &str) -> String {
    fn cut(text: &str, limit: usize) -> String {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() <= limit || limit <= 2 {
            return text.to_owned();
        }
        let head = (limit - 1) / 2;
        let tail = limit - 1 - head;
        let mut out: String = chars.iter().take(head).collect();
        out.push('\u{2026}');
        out.extend(chars.iter().skip(chars.len() - tail));
        out
    }
    if title.chars().count() <= PATH_TITLE_MOST {
        return title.to_owned();
    }
    match title.rsplit_once('.') {
        Some((base, ext)) if !ext.is_empty() && ext.chars().count() <= 8 && !base.is_empty() => {
            let room = PATH_TITLE_MOST.saturating_sub(ext.chars().count() + 1);
            format!("{}.{ext}", cut(base, room))
        }
        _ => cut(title, PATH_TITLE_MOST),
    }
}

/// The items a path shows in `width` when the whole does not fit: the first and the last, an
/// ellipsis for the middle and as many of the items just before the last as fit, as the macOS
/// app's Target path does. `widths` are the items' widths; gives the indices to show, `None`
/// standing for the ellipsis.
pub fn path_fit(widths: &[f32], ellipsis: f32, width: f32) -> Vec<Option<usize>> {
    let all: Vec<Option<usize>> = (0..widths.len()).map(Some).collect();
    if widths.iter().sum::<f32>() <= width || widths.len() <= 2 {
        return all;
    }
    let (Some(first), Some(last)) = (widths.first(), widths.last()) else {
        return all;
    };
    let mut head = true;
    let mut used = first + last + ellipsis;
    if used > width {
        head = false;
        used -= first;
    }
    let mut tail = 0;
    let mut index = widths.len() - 2;
    while index >= 1 {
        let Some(w) = widths.get(index) else { break };
        if used + w > width {
            break;
        }
        used += w;
        tail += 1;
        index -= 1;
    }
    let mut shown = Vec::new();
    if head {
        shown.push(Some(0));
    }
    shown.push(None);
    shown.extend((widths.len() - 1 - tail..widths.len()).map(Some));
    shown
}

/// A file's path as the inspector's Target shows it: in a thin box 20 points high,
/// each item its icon, title and a chevron. A path too long for `width` gives up its middle.
pub fn path_control(ui: &mut Ui, items: &[PathItem], width: f32, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, PATH_HEIGHT), Sense::click());
    let enabled = ui.is_enabled();
    let value = items
        .iter()
        .map(|i| i.title.as_str())
        .collect::<Vec<_>>()
        .join("/");
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Label, enabled, name);
        info.value = None;
        info.current_text_value = Some(value.clone());
        info
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let look = Look::from(ui);
    let painter = &crisp(ui);
    let fill = if look.dark {
        Color32::from_white_alpha(20)
    } else {
        look.well
    };
    painter.rect_filled(rect, rounded(3.0), fill);
    painter.rect_stroke(
        rect,
        rounded(3.0),
        Stroke::new(1.0, look.faint),
        StrokeKind::Inside,
    );
    let titles: Vec<String> = items.iter().map(|i| path_title(&i.title)).collect();
    // The macOS app measures its items in the control's small font though AppKit draws them in
    // the regular one, so it decides what to leave out by that measure; this keeps to it.
    let item_width = |t: &str| text_width(ui, t, Size::Small).ceil() + PATH_ITEM_EXTRA;
    let widths: Vec<f32> = titles.iter().map(|t| item_width(t)).collect();
    let room = rect.width() - 2.0 * PATH_MARGIN;
    let shown = path_fit(&widths, item_width("\u{2026}"), room);
    let painter = painter.with_clip_rect(rect.shrink(1.0));
    let baseline = rect.top() + PATH_BASELINE;
    let mut x = rect.left() + PATH_MARGIN + PATH_LEAD;
    let ink = if enabled { look.dim } else { look.faint };
    for (n, at) in shown.iter().enumerate() {
        let (icon, title) = match at {
            Some(i) => (
                items.get(*i).map_or(PathIcon::None, |item| item.icon),
                titles.get(*i).map_or("", String::as_str),
            ),
            None => (PathIcon::None, "\u{2026}"),
        };
        if icon != PathIcon::None {
            let r = Rect::from_min_size(pos2(x, rect.center().y - 8.0), vec2(16.0, 16.0));
            path_icon(&painter, r, icon, &look);
            x += 16.0 + 4.0;
        }
        let drawn = text_on_baseline(
            &painter,
            pos2(x, baseline),
            Align::Min,
            title,
            font(Size::Regular),
            ink,
        );
        x = drawn.right() + 6.0;
        if n + 1 < shown.len() {
            let c = pos2(x + 0.75, rect.center().y);
            painter.line_segment(
                [c + vec2(-1.0, -3.0), c + vec2(1.0, 0.0)],
                Stroke::new(1.2, ink),
            );
            painter.line_segment(
                [c + vec2(1.0, 0.0), c + vec2(-1.0, 3.0)],
                Stroke::new(1.2, ink),
            );
            x += 3.5 + 6.0;
        }
    }
    response
}

/// The path box's height, the room inside its edge, and each item's room beyond its title: the
/// icon (16), the gap after it (4), before and after the chevron (6 and 6), the chevron (3.5),
/// and a little more the Mac's control keeps.
const PATH_HEIGHT: f32 = 20.0;
const PATH_MARGIN: f32 = 2.0;
const PATH_LEAD: f32 = 7.0;
const PATH_ITEM_EXTRA: f32 = 40.0;
const PATH_BASELINE: f32 = 14.5;

/// A path item's icon: our own plain drawings of a folder, a drive and a page.
fn path_icon(painter: &egui::Painter, r: Rect, icon: PathIcon, look: &Look) {
    let edge = Stroke::new(1.0, tone(look, 0.25));
    match icon {
        PathIcon::Folder => {
            let blue = Color32::from_rgb(100, 180, 235);
            let tab = Rect::from_min_size(r.min + vec2(1.0, 2.5), vec2(6.5, 3.0));
            painter.rect_filled(tab, rounded(1.0), blue.gamma_multiply(0.85));
            let body = Rect::from_min_max(r.min + vec2(1.0, 4.0), r.max - vec2(1.0, 2.5));
            painter.rect_filled(body, rounded(1.5), blue);
        }
        PathIcon::Drive => {
            let body = Rect::from_min_max(r.min + vec2(1.5, 3.0), r.max - vec2(1.5, 3.0));
            painter.rect_filled(body, rounded(2.0), Color32::from_gray(190));
            painter.rect_stroke(body, rounded(2.0), edge, StrokeKind::Inside);
        }
        PathIcon::File => {
            let page = Rect::from_min_max(r.min + vec2(3.0, 1.0), r.max - vec2(3.0, 1.0));
            let fold = 3.5;
            let points = vec![
                page.left_top(),
                pos2(page.right() - fold, page.top()),
                pos2(page.right(), page.top() + fold),
                page.right_bottom(),
                page.left_bottom(),
            ];
            painter.add(Shape::convex_polygon(
                points.clone(),
                Color32::from_gray(250),
                edge,
            ));
            painter.line_segment(
                [
                    pos2(page.right() - fold, page.top()),
                    pos2(page.right() - fold, page.top() + fold),
                ],
                edge,
            );
            painter.line_segment(
                [
                    pos2(page.right() - fold, page.top() + fold),
                    pos2(page.right(), page.top() + fold),
                ],
                edge,
            );
        }
        PathIcon::None => {}
    }
}

/// AppKit's stepper: two arrows on one face, 20 by 26 points. Returns +1, -1 or 0.
pub fn stepper(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, name: &str) -> i32 {
    stepper_sized(ui, salt, name, Size::Regular)
}

/// Where a stepper's chevrons are drawn, measured from AppKit's at 2x: the face's size, the up
/// chevron's tip and arm ends below the top, the down one's above the bottom, and how far out
/// the arms reach.
struct StepperChevrons {
    face: Vec2,
    up: (f32, f32),
    down: (f32, f32),
    reach: f32,
}

fn stepper_chevrons(size: Size) -> StepperChevrons {
    match size {
        Size::Regular => StepperChevrons {
            face: vec2(20.0, 26.0),
            up: (4.25, 8.75),
            down: (4.25, 8.75),
            reach: 4.5,
        },
        // The small one's down chevron sits nearer its edge than the up one does.
        Size::Small | Size::Mini => StepperChevrons {
            face: vec2(17.0, 22.0),
            up: (4.5, 8.25),
            down: (3.25, 7.0),
            reach: 3.75,
        },
    }
}

/// [`stepper`] at a control size: the small one is 17 by 22 points.
pub fn stepper_sized(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    name: &str,
    size: Size,
) -> i32 {
    let id = ui.make_persistent_id(salt);
    let shape = stepper_chevrons(size);
    let (rect, _) = ui.allocate_exact_size(shape.face, Sense::hover());
    let look = Look::from(ui);
    let enabled = ui.is_enabled();
    let top = Rect::from_min_max(rect.min, pos2(rect.right(), rect.center().y));
    let bottom = Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max);
    let up = ui.interact(top, id.with("up"), Sense::click());
    let down = ui.interact(bottom, id.with("down"), Sense::click());
    up.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, format!("{name} +")));
    down.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, format!("{name} −")));
    let painter = &crisp(ui);
    let base = if enabled {
        State::Normal
    } else {
        State::Disabled
    };
    let radius = size.radius();
    painter.rect_filled(rect, rounded(radius), face(&look, base));
    for (half, response, up_arrow) in [(top, &up, true), (bottom, &down, false)] {
        let r = corner(radius);
        let corners = if up_arrow {
            CornerRadius {
                nw: r,
                ne: r,
                sw: 0,
                se: 0,
            }
        } else {
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: r,
                se: r,
            }
        };
        if enabled && response.is_pointer_button_down_on() {
            painter.rect_filled(half, corners, tone(&look, 0.09));
        }
        let w = shape.reach;
        let (tip, ends) = if up_arrow {
            (rect.top() + shape.up.0, rect.top() + shape.up.1)
        } else {
            (rect.bottom() - shape.down.0, rect.bottom() - shape.down.1)
        };
        let x = rect.center().x - 0.25;
        painter.add(Shape::line(
            vec![pos2(x - w, ends), pos2(x, tip), pos2(x + w, ends)],
            Stroke::new(1.75, stepper_ink(&look, enabled)),
        ));
    }
    // The rule between the halves is a point thick just under the middle.
    painter.line_segment(
        [
            pos2(rect.left() + 3.0, rect.center().y + 0.5),
            pos2(rect.right() - 3.0, rect.center().y + 0.5),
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

/// A stepper's chevrons: greys that come out as AppKit's measured 136 on light and 177 on dark
/// (`--example controls` beside `appkit-twins.swift`), not the text's black or white.
fn stepper_ink(look: &Look, enabled: bool) -> Color32 {
    match (enabled, look.dark) {
        (false, _) => look.faint,
        (true, true) => Color32::from_gray(164),
        (true, false) => Color32::from_gray(117),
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
    let painter = &crisp(ui);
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
    crisp(ui).add(Shape::line(
        points,
        Stroke::new(1.5, if enabled { look.dim } else { look.faint }),
    ));
    response
}

/// A colour well: a capsule face holding a capsule of the colour, at the size the macOS app
/// gives its wells (34 by 22).
pub fn colour_well(ui: &mut Ui, colour: Color32, name: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(COLOUR_WELL, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::ColorWell, enabled, name));
    let look = Look::from(ui);
    let state = State::of(ui, &response);
    let painter = &crisp(ui);
    painter.rect_filled(rect, rounded(rect.height() / 2.0), face(&look, state));
    let swatch = rect.shrink(3.0);
    painter.rect_filled(swatch, rounded(swatch.height() / 2.0), colour);
    response
}

/// A colour well's size.
pub const COLOUR_WELL: Vec2 = vec2(34.0, 22.0);

/// A thin line across `width`, AppKit's separator.
pub fn separator(ui: &mut Ui, width: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    let look = Look::from(ui);
    crisp(ui).rect_filled(rect, 0, look.line);
    response
}

/// Draws `text` with its baseline at `at.y`, aligned to `at.x` as `align` says, and gives
/// the rect it takes. Measured from a Mac picture, a baseline places text exactly where the
/// top of a galley does not: a galley's height and baseline are whole points, AppKit's not.
pub fn text_on_baseline(
    painter: &egui::Painter,
    at: Pos2,
    align: Align,
    text: &str,
    font: FontId,
    colour: Color32,
) -> Rect {
    let galley = painter.layout_no_wrap(text.to_owned(), font, colour);
    let baseline = galley
        .rows
        .first()
        .and_then(|r| r.row.glyphs.first())
        .map_or(galley.size().y * 0.8, |g| g.pos.y);
    let x = match align {
        Align::Min => at.x,
        Align::Center => at.x - galley.size().x / 2.0,
        Align::Max => at.x - galley.size().x,
    };
    let rect = Rect::from_min_size(pos2(x, at.y - baseline), galley.size());
    painter.galley(rect.min, galley, colour);
    rect
}

/// An AppKit table's columns (the full-width style): the first starts [`TABLE_LEAD`] in from
/// the table's left, and each next one [`CELL_SPACING`] after the one before. Gives each
/// column's left and right.
pub fn table_columns(left: f32, widths: &[f32]) -> Vec<(f32, f32)> {
    let mut x = left + TABLE_LEAD;
    widths
        .iter()
        .map(|w| {
            let column = (x, x + w);
            x += w + CELL_SPACING;
            column
        })
        .collect()
}

/// Where a table's first column starts, and the room between two columns.
pub const TABLE_LEAD: f32 = 8.0;
pub const CELL_SPACING: f32 = 17.0;

/// A table header cell over the column from `left` to `right` in a header `top` down: its
/// title in the small system font from the column's left, on AppKit's baseline, and, unless it is
/// the last, the short line AppKit draws in the spacing after it.
pub fn header_cell(
    painter: &egui::Painter,
    top: f32,
    (left, right): (f32, f32),
    title: &str,
    look: &Look,
    last: bool,
) {
    text_on_baseline(
        painter,
        pos2(left, top + HEADER_BASELINE),
        Align::Min,
        title,
        font(Size::Small),
        look.text,
    );
    if !last {
        let x = right + 6.5;
        painter.line_segment(
            [pos2(x, top + 6.0), pos2(x, top + 21.5)],
            Stroke::new(1.0, look.line),
        );
    }
}

/// The height AppKit gives a table header, and its title's baseline.
pub const HEADER_HEIGHT: f32 = 28.0;
pub const HEADER_BASELINE: f32 = 18.25;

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

/// A segmented control stretched over `total` points, as AppKit stretches one given a width
/// wider than it fits: each segment its fitting width and an equal share of what is left over.
/// Never narrower than it fits. Returns the segment clicked.
pub fn segments_filling(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    parts: &[Segment<'_>],
    chosen: Option<usize>,
    size: Size,
    total: f32,
) -> Option<usize> {
    let fits: Vec<f32> = parts.iter().map(|p| segment_fit(ui, p, size)).collect();
    let widths = filling(&fits, total);
    segments_at(ui, salt, parts, chosen, size, &widths, None)
}

/// Each segment's width over `total` (one point between segments): its fitting width and an
/// equal share of what is left over.
pub fn filling(fits: &[f32], total: f32) -> Vec<f32> {
    let lines = fits.len().saturating_sub(1) as f32;
    let spare = (total - lines - fits.iter().sum::<f32>()).max(0.0);
    let share = spare / fits.len().max(1) as f32;
    fits.iter().map(|f| f + share).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings page bar at 900 points: Keyboard, OSC and MIDI over 738 points, measured
    /// from AppKit at 263, 236 and 238 (each its fit and a third of the rest).
    #[test]
    fn a_stretched_segmented_control_shares_the_extra_width_equally() {
        let widths = filling(&[77.0, 50.0, 52.0], 738.0);
        let measured = [263.0, 236.0, 238.0];
        for (w, m) in widths.iter().zip(measured) {
            assert!((w - m).abs() <= 1.5, "{widths:?}");
        }
        assert!((widths.iter().sum::<f32>() + 2.0 - 738.0).abs() < 0.01);
        assert_eq!(
            filling(&[80.0, 60.0], 100.0),
            vec![80.0, 60.0],
            "never narrower"
        );
        assert!(filling(&[], 100.0).is_empty());
    }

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

    #[test]
    fn a_long_path_title_is_cut_in_its_middle_keeping_its_extension() {
        assert_eq!(path_title("a.wav"), "a.wav");
        assert_eq!(path_title("abcdefghijklmnopqrst"), "abcdefghijklmnopqrst");
        let cut = path_title("a very long recording of the overture.wav");
        assert_eq!(cut, "a very \u{2026}overture.wav");
        assert_eq!(cut.chars().count(), 20);
        // No extension, or one too long to be one: cut as a whole.
        assert_eq!(
            path_title("abcdefghijklmnopqrstuvwxyz"),
            "abcdefghi\u{2026}qrstuvwxyz"
        );
        assert_eq!(
            path_title("abcdefghijk.lmnopqrstuvwxyz").chars().count(),
            20
        );
    }

    #[test]
    fn a_path_too_long_gives_up_its_middle_folders_first() {
        let widths = [50.0, 60.0, 70.0, 80.0, 90.0];
        let all: Vec<Option<usize>> = (0..5).map(Some).collect();
        assert_eq!(path_fit(&widths, 30.0, 350.0), all);
        // The first and the file stay, then the folders nearest the file as room allows.
        assert_eq!(
            path_fit(&widths, 30.0, 260.0),
            vec![Some(0), None, Some(3), Some(4)]
        );
        assert_eq!(path_fit(&widths, 30.0, 180.0), vec![Some(0), None, Some(4)]);
        // With no room for the first, only the ellipsis and the file.
        assert_eq!(path_fit(&widths, 30.0, 100.0), vec![None, Some(4)]);
        // Two items are never cut.
        assert_eq!(
            path_fit(&[200.0, 200.0], 30.0, 50.0),
            vec![Some(0), Some(1)]
        );
        assert_eq!(path_fit(&[], 30.0, 50.0), Vec::<Option<usize>>::new());
    }
}
