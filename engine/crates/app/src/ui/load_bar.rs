// SPDX-License-Identifier: GPL-3.0-or-later

//! Load to Time (QLab manual p. 149): a bar in the place of the cue-type row, as Find's is. A time
//! typed, or the slider let go, loads the standing-by cue and its sequence to it; a negative time
//! counts back from the end. It is closed in Show Mode.

use eframe::egui::{Align, Key, Ui};
use openlab_core::CueId;
use openlab_core::protocol::{Request, ResultData, TransportAction};

use super::controls::{self, Bezel, Button, Size};
use super::window::{Do, View};
use crate::{strings, times};

/// The field's width, and the bar's room at its ends and between its parts.
const FIELD: f32 = 100.0;
const SLIDER_LEAST: f32 = 100.0;
const INSET: f32 = 12.0;
const GAP: f32 = 8.0;
/// The room round a text field's words, which its place in a row leaves out.
const FIELD_INSET: f32 = 6.0;

/// What the slider's span was last asked for: asked again only when one of these changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpanOf {
    cue: Option<CueId>,
    revision: u64,
    media: u64,
}

/// What the bar holds for one workspace window.
#[derive(Default)]
pub struct State {
    pub open: bool,
    /// The cursor is to go to the field on the next frame.
    focus: bool,
    /// The cursor is in the field.
    pub typing: bool,
    text: String,
    /// The time last loaded, as the field showed it and in seconds (negative: from the end).
    loaded_text: String,
    loaded: Option<f64>,
    /// The standing-by cue the bar is about: another one starts it afresh.
    cue: Option<CueId>,
    span_of: Option<SpanOf>,
    /// How long that cue's sequence lasts, while that is known.
    span: Option<f64>,
    /// Where the slider's knob is, of its whole length.
    knob: f32,
}

impl State {
    /// Ctrl+T: the bar opens; then the cursor goes to its field; then, from there, it closes.
    pub fn toggle(&mut self) {
        if !self.open {
            self.open = true;
        } else if self.typing {
            self.close();
        } else {
            self.focus = true;
        }
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    /// Nothing typed or loaded, for another cue standing by.
    fn about(&mut self, cue: Option<CueId>) {
        *self = Self {
            open: self.open,
            focus: self.focus,
            typing: self.typing,
            cue,
            ..Self::default()
        };
    }

    /// The knob stands at the time last loaded, or at the start while the span is not known.
    fn place_knob(&mut self) {
        let span = self.span.filter(|s| *s > 0.0);
        self.knob = match (span, self.loaded) {
            (None, _) => 0.0,
            (Some(_), None) => self.knob,
            (Some(span), Some(at)) => {
                let at = if at < 0.0 { span + at } else { at };
                (at / span).clamp(0.0, 1.0) as f32
            }
        };
    }

    fn load(&mut self, at: f64) {
        self.loaded = Some(at);
        self.loaded_text.clone_from(&self.text);
        self.place_knob();
    }
}

/// Follows the standing-by cue, and asks the engine how long its sequence is when that may have
/// changed.
fn follow(view: &mut View<'_>) {
    let store = &view.doc.store;
    let cue = store.playhead(view.win.list);
    let bar = &mut view.win.load_bar;
    if cue != bar.cue {
        bar.about(cue);
    }
    let of = SpanOf {
        cue,
        revision: store.revision(),
        media: store.durations_changed,
    };
    if bar.span_of == Some(of) {
        return;
    }
    bar.span_of = Some(of);
    let Some(cue) = cue else { return };
    view.out.push(Do::Ask(
        Request::SequenceSpan { cue },
        Box::new(move |app, key, answer| {
            let span = answer.ok().and_then(|body| match body.data {
                Some(ResultData::SequenceSpan { span }) => span,
                _ => None,
            });
            // Only the newest question's answer counts.
            if let Some(window) = app.window_mut(key)
                && window.load_bar.span_of == Some(of)
            {
                window.load_bar.span = span;
                window.load_bar.place_knob();
            }
        }),
    ));
}

/// The bar. Return loads the time typed; Esc (panic first, as everywhere) closes it.
pub fn bar(ui: &mut Ui, view: &mut View<'_>) {
    follow(view);
    let look = view.look;
    let mut load = None;
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.add_space(INSET - controls::LABEL_INSET);
        let regular = controls::font(Size::Regular);
        controls::label(ui, strings::LOAD_BAR, regular, look.label, None);
        let bar = &mut view.win.load_bar;
        let name = strings::LOAD_BAR_FIELD;
        let field = controls::field_aligned(
            ui,
            &mut bar.text,
            FIELD,
            Size::Regular,
            name,
            strings::LOAD_BAR_HINT,
            Align::Max,
        );
        bar.typing = field.has_focus();
        if bar.focus {
            bar.focus = false;
            field.request_focus();
            super::cue_list::select_all(ui.ctx(), field.id);
        }
        if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            return bar.close();
        }
        if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            // The cursor stays, for the next time to try.
            field.request_focus();
            let said = match (bar.cue, times::parse_signed(&bar.text)) {
                (None, _) => Some(strings::LOAD_BAR_NOTHING),
                (Some(_), None) => {
                    bar.text.clone_from(&bar.loaded_text);
                    Some(strings::BAD_TIME)
                }
                (Some(_), Some(at)) => {
                    load = Some(at);
                    None
                }
            };
            if let Some(said) = said {
                view.out.push(Do::Say(said.to_owned()));
            }
        }

        // The row goes on from the field's words, not its edge.
        ui.add_space(FIELD_INSET);
        let done = Button::new(strings::FIND_DONE).bezel(Bezel::Textured);
        let done_width =
            // A textured button's title has the push button's room each side.
            controls::text_width(ui, strings::FIND_DONE, Size::Regular).ceil() + 24.0;
        let room = ui.available_width() - done_width - GAP - INSET;
        let bar = &mut view.win.load_bar;
        let span = bar.span.filter(|s| *s > 0.0);
        let slider = ui
            .add_enabled_ui(span.is_some(), |ui| {
                let width = room.max(SLIDER_LEAST);
                controls::slider(ui, &mut bar.knob, width, strings::LOAD_BAR_SLIDER)
            })
            .inner;
        // Where it is let go, not on the way there.
        if let Some(span) = span
            && (slider.drag_stopped() || slider.clicked())
        {
            let at = f64::from(bar.knob) * span;
            bar.text = times::running(at);
            load = Some(at);
        }
        if done.width(done_width).show(ui).clicked() {
            bar.close();
        }
    });
    let bar = &mut view.win.load_bar;
    if let (Some(at), Some(cue)) = (load, bar.cue) {
        bar.load(at);
        view.out
            .push(Do::Transport(vec![TransportAction::Load { cue, at }]));
    }
}
