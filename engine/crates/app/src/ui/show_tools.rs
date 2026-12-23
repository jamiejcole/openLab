// SPDX-License-Identifier: GPL-3.0-or-later

//! Output Overrides (Network, Timecode and MIDI cues send nothing, and MIDI input is ignored, for
//! the whole engine, until switched back or the engine restarts), and starting a copy of the
//! media into the show folder, whose end the footer says.

use eframe::egui::{self, RichText};
use openlab_core::protocol::Request;

use super::settings;
use super::tool_window::{self, Tool, Which};
use super::window::View;
use crate::strings::settings as words;

pub fn windows(ctx: &egui::Context, view: &mut View<'_>) {
    overrides(ctx, view);
}

fn overrides(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.settings.overrides_open {
        return;
    }
    let status = view.doc.store.status.as_ref();
    let network = status.is_some_and(|s| s.network_output_disabled);
    let timecode = status.is_some_and(|s| s.timecode_output_disabled);
    let timecode_input = status.is_some_and(|s| s.timecode_input_disabled);
    let midi = status.map(|s| s.midi_overrides).unwrap_or_default();
    let mut open = true;
    let mut change = None;
    let mut input_change = None;
    let which = Which::of(Tool::Overrides);
    tool_window::show(
        ctx,
        view,
        which,
        words::OVERRIDES_TITLE,
        &mut open,
        |ui, view| {
            let (mut n, mut t, mut m) = (network, timecode, midi);
            let mut changed = ui.checkbox(&mut n, words::OVERRIDE_NETWORK).changed();
            // A request of its own, so it never resends the other switches.
            let mut input = timecode_input;
            if ui
                .checkbox(&mut input, words::OVERRIDE_TIMECODE_INPUT)
                .changed()
            {
                input_change = Some(input);
            }
            changed |= ui.checkbox(&mut t, words::OVERRIDE_TIMECODE).changed();
            ui.add_space(4.0);
            ui.label(RichText::new(words::OVERRIDE_MIDI).strong());
            for (value, name) in [
                (&mut m.voice_input_disabled, words::OVERRIDE_VOICE_IN),
                (&mut m.voice_output_disabled, words::OVERRIDE_VOICE_OUT),
                (&mut m.msc_input_disabled, words::OVERRIDE_MSC_IN),
                (&mut m.msc_output_disabled, words::OVERRIDE_MSC_OUT),
                (&mut m.sysex_input_disabled, words::OVERRIDE_SYSEX_IN),
                (&mut m.sysex_output_disabled, words::OVERRIDE_SYSEX_OUT),
            ] {
                changed |= ui.checkbox(value, name).changed();
            }
            if changed {
                change = Some((n, t, m));
            }
            ui.label(
                RichText::new(words::OVERRIDES_NOTE)
                    .small()
                    .color(view.look.dim),
            );
        },
    );
    // The engine sets every switch with each request, so what is sent is all that the window
    // shows.
    if let Some((network_disabled, timecode_disabled, midi)) = change {
        settings::tell(
            view,
            Request::SetOutputOverrides {
                network_disabled,
                timecode_disabled,
                midi,
            },
        );
    }
    if let Some(disabled) = input_change {
        settings::tell(view, Request::SetTimecodeInputOverride { disabled });
    }
    view.win.settings.overrides_open = open;
}

/// Starts copying the workspace's files into its show folder.
pub fn start_copy(view: &mut View<'_>) {
    view.win.settings.problem = None;
    settings::tell(view, Request::CopyMedia);
}
