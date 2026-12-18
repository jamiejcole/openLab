// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace Settings: one file per page. A page draws from the workspace's settings and pushes
//! [`Do::Settings`]; Show Mode does not lock it. What a page asks the engine for (devices, where
//! patches play, the OSC port's state, displays) is kept in [`State`] until the page is opened
//! again.
//!
//! [`Do::Settings`]: super::window::Do::Settings

mod audio;
mod general;
mod keys;
mod midi;
mod midi_controls;
mod network;
mod osc;
mod osc_controls;
mod patch_editor;
mod stage_editor;
mod templates;
pub mod transfer;
mod video;

use eframe::egui::{self, Id, Response, RichText, ScrollArea, TextEdit, Ui, WidgetInfo};
use openlab_core::protocol::{
    DeviceEntry, PatchMappingEntry, Request, ResultData, RouteEntry, StageEntry,
};
use openlab_core::stage_link::Display;
use openlab_core::{Command, OscControlAction, PatchId, RegionId, StageId, TransportKey};

pub(crate) use keys::record as record_key;

use super::actions::Action;
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::client::Answer;
use crate::strings::{self, settings as words};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    General,
    Keys,
    OscControls,
    Templates,
    Audio,
    Video,
    VideoOutputs,
    Network,
    Osc,
    MidiControls,
    MidiOutputs,
}

impl Page {
    pub const ALL: [Self; 11] = [
        Self::General,
        Self::Keys,
        Self::OscControls,
        Self::MidiControls,
        Self::Templates,
        Self::Audio,
        Self::Video,
        Self::VideoOutputs,
        Self::Network,
        Self::Osc,
        Self::MidiOutputs,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::General => strings::PAGE_GENERAL,
            Self::Keys => words::PAGE_KEYS,
            Self::OscControls => words::PAGE_OSC_CONTROLS,
            Self::Templates => words::PAGE_TEMPLATES,
            Self::Audio => words::PAGE_AUDIO,
            Self::Video => words::PAGE_VIDEO,
            Self::VideoOutputs => words::PAGE_VIDEO_OUTPUTS,
            Self::Network => words::PAGE_NETWORK,
            Self::Osc => words::PAGE_OSC,
            Self::MidiControls => words::PAGE_MIDI_CONTROLS,
            Self::MidiOutputs => words::PAGE_MIDI_OUTPUTS,
        }
    }

    /// The heading it is listed under, for the first page under each.
    fn heading(self) -> Option<&'static str> {
        match self {
            Self::General => Some(words::GROUP_GENERAL),
            Self::Keys => Some(words::GROUP_CONTROLS),
            Self::Templates => Some(words::GROUP_TEMPLATES),
            Self::Audio => Some(words::GROUP_AUDIO),
            Self::Video => Some(words::GROUP_VIDEO),
            Self::Network => Some(words::GROUP_NETWORK),
            Self::MidiOutputs => Some(words::GROUP_MIDI),
            _ => None,
        }
    }
}

/// What the settings window remembers between frames.
#[derive(Default)]
pub struct State {
    /// The page whose answers were last asked for: they are asked again when another is shown.
    asked: Option<Page>,
    /// What is being typed in a field, until typing ends.
    draft: Option<(Id, String)>,
    /// The next key pressed becomes this action's key.
    pub capture: Option<TransportKey>,
    /// The next OSC message's address becomes this action's.
    pub osc_capture: Option<OscControlAction>,
    /// The patch editor is open on this patch.
    pub patch: Option<PatchId>,
    patch_tab: patch_editor::Tab,
    /// The stage editor is open on this stage, with this region chosen.
    pub stage: Option<StageId>,
    region: Option<RegionId>,
    template: Option<&'static str>,
    new_passcode: String,
    pub devices: Option<Vec<DeviceEntry>>,
    pub mappings: Option<Vec<PatchMappingEntry>>,
    pub osc_state: Option<OscState>,
    pub displays: Option<Vec<Display>>,
    pub route_displays: Option<(Vec<RouteEntry>, Vec<StageEntry>)>,
    /// What went wrong with the last request of the page.
    pub problem: Option<String>,
    pub import: Option<transfer::Import>,
    /// A settings file being read or written.
    pub job: Option<transfer::Job>,
    pub preferences_open: bool,
    /// This computer's preferences, as the engine answered.
    pub machine: Option<Machine>,
    /// Find Missing Files is open.
    pub missing: Option<crate::ui::missing_files::State>,
    /// The Pre-Show Check is open: its report, once answered.
    pub preshow: Option<Option<Box<openlab_core::protocol::PreshowReport>>>,
    pub overrides_open: bool,
    pub copy_open: bool,
}

/// The app preferences this computer keeps: autosave interval, log level, repeated-OSC window.
#[derive(Default)]
pub struct Machine {
    pub values: Option<(u32, u8, u32)>,
}

/// The OSC port as the engine has it open, or why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscState {
    pub port: u16,
    pub open: bool,
    pub error: Option<String>,
}

impl State {
    /// Esc: what was typed and a key or address being waited for are dropped.
    pub fn cancel(&mut self) {
        self.draft = None;
        self.capture = None;
    }

    /// Says something at the top of the page, as a refusal is said.
    pub fn say(&mut self, text: String) {
        self.problem = Some(text);
    }

    /// Whether text is being typed in one of its fields.
    pub fn typing(&self) -> bool {
        self.draft.is_some()
    }

    /// The page's answers are asked for again when it is next drawn.
    pub fn refresh(&mut self) {
        self.asked = None;
    }
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    // A wait for an OSC address swallows the next message the workspace gets, so it never
    // outlasts the page that asked for it.
    let capturing = view.win.settings_open && view.win.settings_page == Page::OscControls;
    if !capturing && view.win.settings.osc_capture.take().is_some() {
        view.out.push(Do::OscCapture(false));
    }
    if !view.win.settings_open {
        view.win.settings.asked = None;
        view.win.settings.capture = None;
        // The patch and stage editors belong to the settings window.
        view.win.settings.patch = None;
        view.win.settings.stage = None;
        return;
    }
    let mut open = true;
    let title = strings::action(Action::Settings).trim_end_matches('.');
    tool_window::show(
        ctx,
        view,
        Which::of(Tool::Settings),
        title,
        &mut open,
        |ui, view| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(140.0);
                    for page in Page::ALL {
                        if let Some(heading) = page.heading() {
                            ui.add_space(4.0);
                            ui.label(RichText::new(heading).small().color(view.look.dim));
                        }
                        let on = view.win.settings_page == page;
                        if ui.selectable_label(on, page.name()).clicked() {
                            view.win.settings_page = page;
                        }
                    }
                    ui.add_space(12.0);
                    transfer::buttons(ui, view);
                });
                ui.separator();
                ui.vertical(|ui| {
                    if view.win.settings.asked != Some(view.win.settings_page) {
                        view.win.settings.asked = Some(view.win.settings_page);
                        view.win.settings.problem = None;
                        ask_for(view, view.win.settings_page);
                    }
                    ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| show(ui, view));
                });
            });
        },
    );
    view.win.settings_open = open;
    patch_editor::window(ctx, view);
    stage_editor::window(ctx, view);
    transfer::window(ctx, view);
}

fn show(ui: &mut Ui, view: &mut View<'_>) {
    if let Some(problem) = &view.win.settings.problem {
        ui.colored_label(view.look.red, problem);
    }
    match view.win.settings_page {
        Page::General => general::show(ui, view),
        Page::Keys => keys::show(ui, view),
        Page::OscControls => osc_controls::show(ui, view),
        Page::Templates => templates::show(ui, view),
        Page::Audio => audio::show(ui, view),
        Page::Video => video::stages(ui, view),
        Page::VideoOutputs => video::outputs(ui, view),
        Page::Network => network::show(ui, view),
        Page::Osc => osc::show(ui, view),
        // Show Mode locks MIDI controls and patches, as the Mac does.
        Page::MidiControls => {
            ui.add_enabled_ui(!view.doc.show_mode(), |ui| midi_controls::show(ui, view));
        }
        Page::MidiOutputs => {
            ui.add_enabled_ui(!view.doc.show_mode(), |ui| midi::show(ui, view));
        }
    }
}

/// Asks the engine for what a page shows of this machine.
fn ask_for(view: &mut View<'_>, page: Page) {
    match page {
        Page::Audio => {
            devices(view);
            mappings(view);
        }
        Page::Osc => {
            // An engine with no OSC listener refuses the question: that is said as the state.
            let port = view.doc.store.workspace().settings.osc_port;
            view.out.push(Do::Ask(
                Request::OscState,
                Box::new(move |app, key, answer: Answer| {
                    let Some(window) = app.window_mut(key) else {
                        return;
                    };
                    window.settings.osc_state = Some(match answer {
                        Ok(body) => match body.data {
                            Some(ResultData::Osc {
                                port, open, error, ..
                            }) => OscState { port, open, error },
                            _ => return,
                        },
                        Err(_) => OscState {
                            port,
                            open: false,
                            error: Some(words::OSC_NOT_RUNNING.to_owned()),
                        },
                    });
                }),
            ));
        }
        Page::Video | Page::VideoOutputs => {
            ask(view, Request::ListDisplays, |state, data| {
                if let ResultData::Displays { displays, .. } = data {
                    state.displays = Some(displays);
                }
            });
            route_displays(view);
        }
        _ => {}
    }
}

pub(super) fn devices(view: &mut View<'_>) {
    ask(view, Request::ListDevices, |state, data| {
        if let ResultData::Devices { devices, .. } = data {
            state.devices = Some(devices);
        }
    });
}

pub(super) fn mappings(view: &mut View<'_>) {
    ask(view, Request::ListPatchMappings, |state, data| {
        if let ResultData::PatchMappings { patches } = data {
            state.mappings = Some(patches);
        }
    });
}

pub(super) fn route_displays(view: &mut View<'_>) {
    ask(view, Request::ListRouteDisplays, |state, data| {
        if let ResultData::RouteDisplays { routes, stages } = data {
            state.route_displays = Some((routes, stages));
        }
    });
}

/// A request whose answer the page keeps. A refusal is shown at the top of the page.
pub(super) fn ask(
    view: &mut View<'_>,
    request: Request,
    then: impl FnOnce(&mut State, ResultData) + 'static,
) {
    view.out.push(Do::Ask(
        request,
        Box::new(move |app, key, answer: Answer| {
            let Some(window) = app.window_mut(key) else {
                return;
            };
            match answer {
                Ok(body) => {
                    if let Some(data) = body.data {
                        then(&mut window.settings, data);
                    }
                }
                Err(failure) => window.settings.problem = Some(strings::failure(&failure)),
            }
        }),
    ));
}

/// A request that changes something of this machine; what the page shows is asked for again
/// after it, and a refusal is shown at the top of the page.
pub(super) fn tell(view: &mut View<'_>, request: Request) {
    view.out.push(Do::Ask(
        request,
        Box::new(move |app, key, answer: Answer| {
            let Some(window) = app.window_mut(key) else {
                return;
            };
            if let Err(failure) = answer {
                window.settings.problem = Some(strings::failure(&failure));
            }
            window.settings.refresh();
        }),
    ));
}

/// An edit of the workspace's settings.
pub(super) fn set(view: &mut View<'_>, command: Command) {
    view.out.push(Do::Settings(command));
}

/// A text field that shows `shown` and gives what was typed when typing ends (Enter, Tab, a click
/// elsewhere) and it differs. `name` names it to a screen reader and tells it apart.
pub(super) fn text(
    ui: &mut Ui,
    state: &mut State,
    name: &str,
    shown: &str,
    width: f32,
) -> Option<String> {
    let label = name;
    let id = ui.make_persistent_id(name);
    let mut text = match &state.draft {
        Some((d, text)) if *d == id => text.clone(),
        _ => shown.to_owned(),
    };
    // Sized outright: a grid column would otherwise keep the narrow width of its first frame.
    let size = egui::vec2(width, ui.spacing().interact_size.y);
    let response = ui.add_sized(size, TextEdit::singleline(&mut text).id(id));
    named(&response, label, &text);
    if response.has_focus() || response.changed() {
        state.draft = Some((id, text));
    }
    if response.lost_focus()
        && let Some((_, text)) = state.draft.take_if(|(d, _)| *d == id)
    {
        return (text != shown).then_some(text);
    }
    None
}

/// A number typed in a field: `None` until typing ends with a number in `range`; anything else
/// is said and the old value stays.
pub(super) fn number(
    ui: &mut Ui,
    view: &mut View<'_>,
    name: &str,
    shown: f64,
    range: std::ops::RangeInclusive<f64>,
    width: f32,
) -> Option<f64> {
    let typed = text(ui, &mut view.win.settings, name, &trim(shown), width)?;
    match typed.trim().parse::<f64>() {
        Ok(value) if value.is_finite() && range.contains(&value) => Some(value),
        _ => {
            view.win.settings.problem = Some(words::out_of_range(*range.start(), *range.end()));
            None
        }
    }
}

/// A number as typed: no trailing zeros.
pub(super) fn trim(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// Names a widget to a screen reader (and to the tests).
pub(super) fn named(response: &Response, name: &str, value: &str) {
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(egui::Role::TextInput, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
}

/// A small heading over part of a page.
pub(super) fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).strong());
}

/// A line under a control that says what it does.
pub(super) fn note(ui: &mut Ui, view: &View<'_>, text: &str) {
    ui.label(RichText::new(text).small().color(view.look.dim));
}
