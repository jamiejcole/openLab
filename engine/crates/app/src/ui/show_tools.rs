// SPDX-License-Identifier: GPL-3.0-or-later

//! Output Overrides (what Network, Timecode and MIDI cues send, and OSC, timecode and MIDI input,
//! held back for the whole engine until switched back or the engine restarts), and starting a copy of the
//! media into the show folder, whose end the footer says.

use eframe::egui::{self, Sense, Ui, UiBuilder};
use openlab_core::MidiOverrides;
use openlab_core::protocol::{NetworkOutputOverrides, Request};

use super::controls::{self, Size};
use super::settings::{self, Form, NetworkInput};
use super::theme::{Look, semibold};
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::client::Answer;
use crate::strings::{self, settings as words};

pub fn windows(ctx: &egui::Context, view: &mut View<'_>) {
    overrides(ctx, view);
}

/// The panel's insets and the room between its columns, as the Mac's.
const INSET: egui::Vec2 = egui::vec2(16.0, 14.0);
const COLUMN_GAP: f32 = 18.0;
/// The headings' size.
const HEADING: f32 = 11.0;

/// The switches as ticked: a tick lets that kind in or out, as on the Mac.
#[derive(Clone, Copy, PartialEq)]
struct Switches {
    input: NetworkInput,
    network: NetworkOutputOverrides,
    timecode_in_off: bool,
    timecode_off: bool,
    midi: MidiOverrides,
}

/// The switches clicked and not yet in a status. Each request says all of its group, and a status
/// can be a quarter of a second behind a click: without this a second click would send the first
/// switch as it was, and so turn it back.
#[derive(Debug, Default)]
pub(super) struct Asked {
    input: Option<NetworkInput>,
    timecode_in_off: Option<bool>,
    outputs: Option<(NetworkOutputOverrides, bool, MidiOverrides)>,
    unanswered: usize,
    /// The statuses that had come when the last answer did: the next one says what was done.
    answered_at: u64,
}

impl Asked {
    /// What the window shows: what the engine says, under what was clicked until it has said so.
    fn over(&mut self, engine: Switches, statuses: u64) -> Switches {
        if self.unanswered == 0 && self.answered_at != statuses {
            self.release();
        }
        let (network, timecode_off, midi) =
            (self.outputs).unwrap_or((engine.network, engine.timecode_off, engine.midi));
        Switches {
            input: self.input.unwrap_or(engine.input),
            network,
            timecode_in_off: self.timecode_in_off.unwrap_or(engine.timecode_in_off),
            timecode_off,
            midi,
        }
    }

    /// A refused switch, or one with no answer, leaves no tick of its own.
    fn answered(&mut self, taken: bool, statuses: u64) {
        self.unanswered = self.unanswered.saturating_sub(1);
        self.answered_at = statuses;
        if !taken {
            self.release();
        }
    }

    fn release(&mut self) {
        self.input = None;
        self.timecode_in_off = None;
        self.outputs = None;
    }
}

/// [`settings::tell`] for a switch, which counts its answer.
fn ask(view: &mut View<'_>, request: Request) {
    view.win.settings.overrides_asked.unanswered += 1;
    view.out.push(Do::Ask(
        request,
        Box::new(move |app, key, answer: Answer| {
            let statuses = app.client.doc(key).map_or(0, |doc| doc.store.statuses);
            let Some(window) = app.window_mut(key) else {
                return;
            };
            let settings = &mut window.settings;
            settings.overrides_asked.answered(answer.is_ok(), statuses);
            if let Err(failure) = answer {
                settings.problem = Some(strings::failure(&failure));
            }
            settings.refresh();
        }),
    ));
}

fn overrides(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.settings.overrides_open {
        return;
    }
    let status = view.doc.store.status.as_ref();
    let engine = Switches {
        input: NetworkInput::of(&view.doc.store),
        network: status.map(|s| s.network_output()).unwrap_or_default(),
        timecode_in_off: status.is_some_and(|s| s.timecode_input_disabled),
        timecode_off: status.is_some_and(|s| s.timecode_output_disabled),
        midi: status.map(|s| s.midi_overrides).unwrap_or_default(),
    };
    let known = status.is_some();
    let statuses = view.doc.store.statuses;
    let shown = view.win.settings.overrides_asked.over(engine, statuses);
    let mut open = true;
    let mut asked = shown;
    let which = Which::of(Tool::Overrides);
    tool_window::show(
        ctx,
        view,
        which,
        words::OVERRIDES_TITLE,
        &mut open,
        |ui, _| {
            ui.add_enabled_ui(known, |ui| switches(ui, &mut asked));
        },
    );
    if asked.input != shown.input {
        view.win.settings.overrides_asked.input = Some(asked.input);
        ask(
            view,
            Request::SetNetworkInputOverrides {
                external_disabled: asked.input.external_off,
                local_disabled: asked.input.local_off,
            },
        );
    }
    // A request of its own, so it never resends the other switches.
    if asked.timecode_in_off != shown.timecode_in_off {
        let disabled = asked.timecode_in_off;
        view.win.settings.overrides_asked.timecode_in_off = Some(disabled);
        ask(view, Request::SetTimecodeInputOverride { disabled });
    }
    // The engine sets the rest with each request, so what is sent is all that the window shows.
    let outputs = |s: &Switches| (s.network, s.timecode_off, s.midi);
    if outputs(&asked) != outputs(&shown) {
        view.win.settings.overrides_asked.outputs = Some(outputs(&asked));
        ask(
            view,
            Request::SetOutputOverrides {
                network_disabled: asked.network.is_all(),
                network: Some(asked.network),
                timecode_disabled: asked.timecode_off,
                midi: asked.midi,
            },
        );
    }
    view.win.settings.overrides_open = open;
}

/// The Mac panel's grid: inputs at the left and outputs at the right, a section for each kind.
fn switches(ui: &mut Ui, s: &mut Switches) {
    let whole = ui.max_rect();
    ui.allocate_rect(whole, Sense::hover());
    let inside = whole.shrink2(INSET);
    let mut child = ui.new_child(UiBuilder::new().max_rect(inside));
    let ui = &mut child;
    let look = Look::from(ui);
    let left = [
        words::OVERRIDE_VOICE_IN,
        words::OVERRIDE_MSC_IN,
        words::OVERRIDE_SYSEX_IN,
        words::OVERRIDE_EXTERNAL_INPUT,
        words::OVERRIDE_LOCAL_INPUT,
        words::OVERRIDE_TIMECODE_INPUT,
    ];
    let first = left
        .iter()
        .map(|t| settings::check_width(ui, t))
        .fold(0.0_f32, f32::max);
    let second = first + COLUMN_GAP;
    let mut form = Form::new(ui);
    let heading = |ui: &mut Ui, form: &mut Form, x: f32, text: &str| {
        form.words(ui, x, first, text, semibold(HEADING), look.label_dim)
    };
    let h = heading(ui, &mut form, 0.0, words::OVERRIDE_MIDI);
    form.next(h, 0.0);
    heading(ui, &mut form, 0.0, words::OVERRIDE_IN);
    let h = heading(ui, &mut form, second, words::OVERRIDE_OUT);
    form.next(h, 0.0);
    let m = &mut s.midi;
    for (input, output) in [
        (
            (&mut m.voice_input_disabled, words::OVERRIDE_VOICE_IN),
            (&mut m.voice_output_disabled, words::OVERRIDE_VOICE_OUT),
        ),
        (
            (&mut m.msc_input_disabled, words::OVERRIDE_MSC_IN),
            (&mut m.msc_output_disabled, words::OVERRIDE_MSC_OUT),
        ),
        (
            (&mut m.sysex_input_disabled, words::OVERRIDE_SYSEX_IN),
            (&mut m.sysex_output_disabled, words::OVERRIDE_SYSEX_OUT),
        ),
    ] {
        row(ui, &mut form, second, input, output);
    }
    section(ui, &mut form, inside.width());
    let h = heading(ui, &mut form, 0.0, words::OVERRIDES_OF_NETWORK);
    form.next(h, 0.0);
    row(
        ui,
        &mut form,
        second,
        (&mut s.input.external_off, words::OVERRIDE_EXTERNAL_INPUT),
        (
            &mut s.network.external_disabled,
            words::OVERRIDE_EXTERNAL_OUTPUT,
        ),
    );
    row(
        ui,
        &mut form,
        second,
        (&mut s.input.local_off, words::OVERRIDE_LOCAL_INPUT),
        (&mut s.network.local_disabled, words::OVERRIDE_LOCAL_OUTPUT),
    );
    section(ui, &mut form, inside.width());
    let h = heading(ui, &mut form, 0.0, words::OVERRIDES_OF_TIMECODE);
    form.next(h, 0.0);
    row(
        ui,
        &mut form,
        second,
        (&mut s.timecode_in_off, words::OVERRIDE_TIMECODE_INPUT),
        (&mut s.timecode_off, words::OVERRIDE_TIMECODE),
    );
    form.y += 2.0;
    form.note(ui, words::OVERRIDES_NOTE, inside.width(), 0.0);
}

/// The line over a section, with the Mac grid's paddings round it.
fn section(ui: &Ui, form: &mut Form, width: f32) {
    form.y += 3.0;
    form.rule(ui, width);
    form.y += 1.0;
}

/// A switch, and the one beside it: each holds `off`, and its tick is that it is on.
fn row(
    ui: &mut Ui,
    form: &mut Form,
    second: f32,
    input: (&mut bool, &str),
    output: (&mut bool, &str),
) {
    let height = Size::Regular.line();
    for (x, (off, name)) in [(0.0, input), (second, output)] {
        let width = settings::check_width(ui, name);
        let mut cell = form.cell(ui, x, width, height);
        let mut on = !*off;
        if controls::checkbox(&mut cell, &mut on, name).changed() {
            *off = !on;
        }
    }
    form.next(height, 0.0);
}

/// Starts copying the workspace's files into its show folder.
pub fn start_copy(view: &mut View<'_>) {
    view.win.settings.problem = None;
    settings::tell(view, Request::CopyMedia);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_is_shown_until_a_status_after_its_answer_or_a_refusal() {
        let engine = Switches {
            input: NetworkInput::default(),
            network: NetworkOutputOverrides::default(),
            timecode_in_off: false,
            timecode_off: false,
            midi: MidiOverrides::default(),
        };
        let off = NetworkInput {
            external_off: true,
            local_off: false,
        };
        let click = |asked: &mut Asked| {
            asked.input = Some(off);
            asked.unanswered += 1;
        };
        let mut asked = Asked::default();
        click(&mut asked);
        assert!(asked.over(engine, 5).input == off);
        asked.answered(true, 5);
        assert!(asked.over(engine, 5).input == off);
        assert!(asked.over(engine, 6).input == engine.input);
        click(&mut asked);
        asked.answered(false, 6);
        assert!(asked.over(engine, 6).input == engine.input);
    }
}
