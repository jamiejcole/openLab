// SPDX-License-Identifier: GPL-3.0-or-later

//! A Mic cue's rows of the I/O tab, as the macOS app's (QLab 5 manual pp. 186-187): the audio
//! input patch with an Edit button, then how many channels it takes and the input it starts at,
//! with the inputs its device has, and the cue's problem in words while it is broken. The output
//! patch rows under the rule are the Audio cue's.

use eframe::egui::{self, Role, Ui, WidgetInfo};
use openlab_core::{Command, Crosspoint, Cue, CueKind, InputDevice, InputPatch, InputPatchId};

use super::io::{row, value};
use super::{Chosen, pick, popup_width};
use crate::cues;
use crate::strings;
use crate::ui::audio_inputs as inputs;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::settings::Page;
use crate::ui::theme::Look;
use crate::ui::window::View;

/// The input pop-up's least width, as the Mac's.
const INPUT_LEAST: f32 = 200.0;

/// What a Mic cue reads: its input patch, channels and first channel.
fn mic(cue: &Cue) -> Option<(Option<InputPatchId>, u16, u16)> {
    match &cue.kind {
        CueKind::Mic {
            input_patch,
            channels,
            first_channel,
            ..
        } => Some((*input_patch, *channels, *first_channel)),
        _ => None,
    }
}

/// What a choice in the input pop-up does.
enum Chose {
    Patch(Option<InputPatchId>),
    Settings,
    New(InputDevice),
}

/// The rows. `free`: not in Show Mode, so the pop-ups take choices; Edit opens the settings in
/// Show Mode too, since that edits nothing.
pub fn rows(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, labels: f32, free: bool) {
    inputs::ask_devices(view);
    let store = &view.doc.store;
    let patches = store.workspace().input_patches.clone();
    let devices = store.input_devices.as_ref().map(|d| d.devices.clone());
    let devices = devices.as_deref();
    // An input of another computer is chosen there.
    let offered = if view.doc.is_remote() {
        Vec::new()
    } else {
        inputs::offered(devices)
    };
    let cue = chosen.first();
    let Some((current, channels, first)) = mic(cue) else {
        return;
    };
    let patch = current.and_then(|id| patches.iter().find(|p| p.id == id));
    let gone = current.is_some() && patch.is_none();
    let line = Size::Small.height();
    row(ui, labels, strings::MIC_INPUT, line, |ui| {
        let edit = ctl::Button::new(strings::EDIT_PATCH).size(Size::Small);
        let width = (ui.available_width() - edit.fitting(ui).x - 8.0).max(INPUT_LEAST);
        let chose = ui
            .add_enabled_ui(free, |ui| {
                input_popup(ui, width, &patches, devices, &offered, current, gone)
            })
            .inner;
        if edit
            .show(ui)
            .on_hover_text(strings::MIC_EDIT_INPUT)
            .clicked()
        {
            open_settings(view);
        }
        match chose {
            None => {}
            Some(Chose::Settings) => open_settings(view),
            Some(Chose::Patch(to)) => super::change(view, chosen, None, |kind| {
                if let CueKind::Mic { input_patch, .. } = kind {
                    *input_patch = to;
                }
            }),
            Some(Chose::New(device)) => new_patch(view, chosen, &patches, device),
        }
    });
    let inputs_here = inputs::device_inputs(patch, devices);
    row(ui, labels, strings::MIC_CHANNELS, line, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let counts = inputs::channel_counts(inputs_here, channels);
        let starts = inputs::first_inputs(inputs_here, channels, first);
        let picked = ui
            .add_enabled_ui(free, |ui| {
                let count = numbers(ui, strings::MIC_CHANNELS, &counts, channels);
                value(ui, strings::MIC_FROM, line);
                let start = numbers(ui, strings::MIC_FROM, &starts, first);
                (count, start)
            })
            .inner;
        let device = patch.map(|p| &p.device);
        let said = match (inputs_here, device) {
            (Some(n), _) => strings::mic_inputs(n),
            (None, Some(d)) if inputs::is_missing(d, devices) => {
                strings::OUTPUT_FORMAT_NOT_CONNECTED.to_owned()
            }
            _ => String::new(),
        };
        if !said.is_empty() {
            value(ui, &said, line);
        }
        if let (Some(to), _) = picked {
            set_channels(view, chosen, to, inputs_here);
        }
        if let (_, Some(to)) = picked {
            super::change(view, chosen, None, |kind| {
                if let CueKind::Mic { first_channel, .. } = kind {
                    *first_channel = to;
                }
            });
        }
    });
    let problem = (view.doc.store.problems(cue.id).iter()).find(|p| !p.lets_play());
    if let Some(problem) = problem {
        let label = crate::ui::warnings::labeler(&view.doc.store);
        let words = strings::problem(problem, "mic", &label);
        // As the Mac's grid: 3 points under the channel row, and the rule 2 points under it
        // (the tab's rows are 8 apart).
        ui.add_space(3.0 - 8.0);
        ui.horizontal(|ui| {
            ui.add_space(labels + 8.0);
            let look = Look::from(ui);
            let width = ui.available_width();
            let font = ctl::font(Size::Small);
            let job = egui::text::LayoutJob::simple(words.clone(), font, look.orange, width);
            let galley = ui.painter().layout_job(job);
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(width, galley.size().y), egui::Sense::hover());
            response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &words));
            ui.painter().galley(
                egui::pos2(rect.left() + 2.0, rect.top()),
                galley,
                look.orange,
            );
        });
        ui.add_space(-6.0);
    }
}

/// A small pop-up of numbers, as wide as its widest; the number picked, when another.
fn numbers(ui: &mut Ui, name: &str, values: &[u16], now: u16) -> Option<u16> {
    let items: Vec<(u16, String)> = values.iter().map(|n| (*n, n.to_string())).collect();
    let width = popup_width(ui, items.iter().map(|i| i.1.as_str()), Size::Small);
    let shown = values.contains(&now).then_some(&now);
    pick(ui, name, width, shown, &items)
}

/// The input pop-up's menu (as the Mac's): each input patch with the device it reads, then
/// none, opening the Audio Inputs settings, and a submenu that makes a new patch on a device of
/// this computer and puts the cue on it; a last item for a patch that is gone.
fn input_popup(
    ui: &mut Ui,
    width: f32,
    patches: &[InputPatch],
    devices: Option<&[openlab_core::InputDeviceEntry]>,
    offered: &[InputDevice],
    current: Option<InputPatchId>,
    gone: bool,
) -> Option<Chose> {
    let items: Vec<(InputPatchId, String)> = patches
        .iter()
        .map(|p| {
            (
                p.id,
                strings::mic_patch_item(&p.name, &inputs::title(&p.device, devices)),
            )
        })
        .collect();
    let text = match current {
        None => strings::IO_PATCH_NONE.to_owned(),
        Some(id) => items
            .iter()
            .find(|(item, _)| *item == id)
            .map_or_else(|| strings::MIC_PATCH_GONE.to_owned(), |(_, t)| t.clone()),
    };
    let (response, chose) = ctl::popup(ui, &text, Some(width), Size::Small, false, |ui| {
        let mut chose = None;
        for (id, title) in &items {
            let on = current == Some(*id);
            if ctl::menu_choice(ui, on, title).clicked() && !on {
                chose = Some(Chose::Patch(Some(*id)));
            }
        }
        if !items.is_empty() {
            ctl::menu_separator(ui);
        }
        if ctl::menu_choice(ui, current.is_none(), strings::IO_PATCH_NONE).clicked()
            && current.is_some()
        {
            chose = Some(Chose::Patch(None));
        }
        ctl::menu_separator(ui);
        if ui.add(ctl::menu_item(strings::MIC_SETTINGS)).clicked() {
            chose = Some(Chose::Settings);
        }
        ctl::submenu(ui, strings::MIC_NEW_PATCH, |ui| {
            for device in offered {
                if ui
                    .add(ctl::menu_item(inputs::title(device, devices)))
                    .clicked()
                {
                    chose = Some(Chose::New(device.clone()));
                    ui.close();
                }
            }
        });
        if gone {
            ctl::menu_separator(ui);
            ui.add_enabled(false, ctl::menu_item(strings::MIC_PATCH_GONE));
        }
        chose
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, strings::MIC_INPUT);
        info.current_text_value = Some(text.clone());
        info
    });
    chose.flatten()
}

fn open_settings(view: &mut View<'_>) {
    view.win.settings_open = true;
    view.win.settings_page = Page::AudioInputs;
}

/// A new patch on `device`, the shown Mic cues put on it, one undo step.
fn new_patch(view: &mut View<'_>, chosen: Chosen<'_>, patches: &[InputPatch], device: InputDevice) {
    let patch = inputs::new_patch(device, patches);
    let id = patch.id;
    let mut commands = vec![Command::AddInputPatch {
        index: patches.len(),
        patch,
    }];
    commands.extend(chosen.iter().filter_map(|cue| {
        cues::change(cue, |kind| {
            if let CueKind::Mic { input_patch, .. } = kind {
                *input_patch = Some(id);
            }
        })
    }));
    if let Some(command) = cues::all(commands) {
        view.edit(command);
    }
}

/// A channel count chosen, as the Mac's: a first input that would leave too few after it moves
/// down so they all fit, and each channel added is routed at 0 dB to the cue output of its
/// number, when the cue's patch has it and the channel has no route yet, so it is heard.
fn set_channels(view: &mut View<'_>, chosen: Chosen<'_>, to: u16, inputs_here: Option<u16>) {
    let doc = view.doc;
    let workspace = doc.store.workspace();
    let commands: Vec<Command> = chosen
        .iter()
        .filter_map(|cue| {
            let outputs = cue
                .kind
                .sound_patch()
                .and_then(|id| workspace.patches.iter().find(|p| p.id == id))
                .map_or(0, |p| p.outputs.len());
            cues::change(cue, |kind| {
                let CueKind::Mic {
                    channels,
                    first_channel,
                    levels,
                    ..
                } = kind
                else {
                    return;
                };
                let had = *channels;
                *channels = to;
                if let Some(n) = inputs_here
                    && first_channel.saturating_add(to).saturating_sub(1) > n
                {
                    *first_channel = n.saturating_sub(to).saturating_add(1).max(1);
                }
                for input in u32::from(had)..u32::from(to) {
                    let taken = levels.crosspoints.iter().any(|c| c.input == input);
                    if (input as usize) < outputs && !taken {
                        levels.crosspoints.push(Crosspoint {
                            input,
                            output: input,
                            db: 0.0,
                            mute: false,
                        });
                    }
                }
            })
        })
        .collect();
    if let Some(command) = cues::all(commands) {
        view.edit(command);
    }
}
