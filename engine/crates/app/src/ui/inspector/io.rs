// SPDX-License-Identifier: GPL-3.0-or-later

//! I/O: the file a cue plays, the patch its sound plays to and, for a Video or Text cue, the
//! stage its picture is drawn on.

use eframe::egui::{self, Ui};
use openlab_core::protocol::{
    DeviceEntry, OutputState, OutputStatus, PatchMappingEntry, Request, ResultData, WireResolution,
};
use openlab_core::{
    Command, CueKind, CueLevels, CueProperty, OutputRoute, PatchId, StageId, VideoClock,
};

use super::{Chosen, basics, change, label_sized, pick, pick_ruled, popup_width, set};
use crate::strings;
use crate::ui::actions::Action;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::settings;
use crate::ui::theme::Look;
use crate::ui::window::{Do, View};

/// The labels' column: as wide as the longest of them, as the macOS app's grid.
fn labels_width(ui: &Ui) -> f32 {
    [
        strings::FILE,
        strings::VIDEO_FORMAT,
        strings::SOUND_FORMAT,
        strings::STAGE,
        strings::OUTPUT_PATCH,
        strings::OUTPUT_FORMAT,
        strings::MIC_INPUT,
        strings::MIC_CHANNELS,
    ]
    .iter()
    .map(|t| ctl::text_width(ui, t, Size::Small).ceil())
    .fold(0.0, f32::max)
}

/// A row of the grid: the label at the right of its column, then what `add` draws.
pub(super) fn row(ui: &mut Ui, labels: f32, title: &str, height: f32, add: impl FnOnce(&mut Ui)) {
    // The row is as high as its controls: a horizontal layout starts at the interact height.
    let keep = ui.spacing().interact_size.y;
    ui.spacing_mut().interact_size.y = height;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        label_sized(ui, labels, title, height);
        add(ui);
    });
    ui.spacing_mut().interact_size.y = keep;
}

/// A value of the grid in the small font.
pub(super) fn value(ui: &mut Ui, text: &str, height: f32) {
    let colour = Look::from(ui).label;
    value_in(ui, text, height, colour);
}

/// What stands for a value there is none of, or that differs between the cues.
fn no_value(ui: &mut Ui, text: &str, height: f32) {
    let colour = Look::from(ui).label_dim;
    value_in(ui, text, height, colour);
}

/// A format the chosen cues share, or that they differ, or that it is not read.
fn format_value(ui: &mut Ui, shared: Option<Option<String>>, height: f32) {
    match shared {
        Some(Some(format)) => value(ui, &format, height),
        Some(None) => no_value(ui, strings::NOT_READ, height),
        None => no_value(ui, strings::MIXED, height),
    }
}

fn value_in(ui: &mut Ui, text: &str, height: f32, colour: egui::Color32) {
    let galley = ctl::truncated(ui, text, Size::Small, ui.available_width(), colour);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + 4.0, height),
        egui::Sense::hover(),
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
        galley,
        colour,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

fn patch_of(kind: &CueKind) -> Option<Option<PatchId>> {
    match kind {
        CueKind::Audio { patch, .. } => Some(Some(*patch)),
        CueKind::Video { sound, .. } => Some(sound.patch),
        CueKind::Mic { patch, .. } => Some(*patch),
        _ => None,
    }
}

fn stage_of(kind: &CueKind) -> Option<Option<StageId>> {
    match kind {
        CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => Some(*stage),
        _ => None,
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let video = matches!(cue.kind, CueKind::Video { .. });
    let text = matches!(cue.kind, CueKind::Text { .. });
    let free = !view.doc.edit_locked();
    let labels = labels_width(ui);
    let whole = ui.max_rect();
    // A Mic cue has no file: its input rows, then its output patch, which may be none (QLab 5
    // manual p. 186).
    if matches!(cue.kind, CueKind::Mic { .. }) {
        ui.spacing_mut().item_spacing.y = 8.0;
        super::mic::rows(ui, view, chosen, labels, free);
        rule(ui, view, whole);
        ui.add_enabled_ui(free, |ui| patch_row(ui, view, chosen, true, labels));
        return;
    }
    // Each row locks what edits the cue: the file is shown, and the stage watched, in Show Mode too.
    ui.spacing_mut().item_spacing.y = 8.0;
    if !text {
        row(ui, labels, strings::FILE, 20.0, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            basics::file_row(ui, view, chosen);
        });
        ui.add_enabled_ui(free, |ui| format_rows(ui, view, chosen, labels));
    }
    if video || text {
        stage_row(ui, view, chosen, labels);
    }
    // A Video cue whose movie has no sound has no patch to choose.
    let sounds = |c| super::levels::sounds(&view.doc.store, c);
    if text || (video && !chosen.iter().all(sounds)) {
        return;
    }
    rule(ui, view, whole);
    ui.add_enabled_ui(free, |ui| patch_row(ui, view, chosen, video, labels));
}

/// The rule over the output rows: edge to edge of the tab, 12 points from the rows each side.
fn rule(ui: &mut Ui, view: &View<'_>, whole: egui::Rect) {
    ui.add_space(12.0 - 8.0);
    let y = ui.cursor().top().round() + 0.5;
    ui.painter().line_segment(
        [
            egui::pos2(whole.left() - 12.0, y),
            egui::pos2(whole.right() + 12.0, y),
        ],
        egui::Stroke::new(1.0, view.look.line),
    );
    ui.add_space(12.0);
}

fn format_rows(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, labels: f32) {
    let line = Size::Small.height();
    let store = &view.doc.store;
    let video = chosen
        .iter()
        .all(|c| matches!(c.kind, CueKind::Video { .. }));
    let one = (!chosen.many()).then(|| chosen.first());
    // A row with no file has nothing to say, so it is left out.
    let no_file = |c: &openlab_core::Cue| c.kind.media().is_none_or(|m| m.as_str().is_empty());
    if chosen.iter().all(no_file) {
        return;
    }
    if video {
        let format = chosen.same(|c| {
            let picture = store.durations.get(&c.id)?.picture.as_ref()?;
            Some(strings::picture_format(picture))
        });
        row(ui, labels, strings::VIDEO_FORMAT, line, |ui| {
            // The clock pop-up keeps its whole title at the row's right; the format takes the rest.
            let clock_width = [strings::CLOCK_VIDEO, strings::CLOCK_AUDIO]
                .iter()
                .map(|t| ctl::text_width(ui, t, Size::Small).ceil())
                .fold(0.0, f32::max)
                + CLOCK_INSETS;
            let room = (ui.available_width() - clock_width - 8.0).max(40.0);
            ui.allocate_ui(egui::vec2(room, line), |ui| format_value(ui, format, line));
            let items = [
                (VideoClock::Video, strings::CLOCK_VIDEO.to_owned()),
                (VideoClock::Audio, strings::CLOCK_AUDIO.to_owned()),
            ];
            let now = chosen.same(|c| match &c.kind {
                CueKind::Video { sound, .. } => sound.clock,
                _ => VideoClock::Video,
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let picked = ui
                    .scope(|ui| pick(ui, strings::VIDEO_CLOCK, clock_width, now.as_ref(), &items));
                picked.response.on_hover_text(strings::VIDEO_CLOCK_TIP);
                if let Some(clock) = picked.inner {
                    change(view, chosen, None, |kind| {
                        if let CueKind::Video { sound, .. } = kind {
                            sound.clock = clock;
                        }
                    });
                }
            });
        });
    } else if chosen.iter().all(|c| c.kind.media().is_some()) {
        let format = chosen.same(|c| {
            let f = store.durations.get(&c.id)?.audio_file.as_ref()?;
            Some(strings::sound_format(&f.codec, f.channels, f.sample_rate))
        });
        row(ui, labels, strings::FORMAT, 16.0, |ui| {
            format_value(ui, format, 16.0)
        });
    }
    // Of several cues that all have sound, the track each plays: chosen one cue at a time.
    if video && chosen.many() && chosen.iter().all(|c| super::levels::sounds(store, c)) {
        let format = chosen.same(|c| {
            let media = store.durations.get(&c.id)?;
            let played = media.audio_track.unwrap_or_default() as usize;
            let track = (media.audio_tracks.get(played)).or_else(|| media.audio_tracks.first())?;
            Some(strings::sound_format(
                &track.codec,
                track.channels,
                track.sample_rate,
            ))
        });
        row(ui, labels, strings::SOUND_FORMAT, line, |ui| {
            format_value(ui, format, line)
        });
    }
    let (Some(cue), Some(media)) = (one, one.and_then(|c| store.durations.get(&c.id))) else {
        return;
    };
    let tracks = &media.audio_tracks;
    if tracks.is_empty() {
        return;
    }
    let stored = match &cue.kind {
        CueKind::Video { sound, .. } => sound.audio_track,
        _ => 0,
    };
    let known = (stored as usize) < tracks.len();
    row(ui, labels, strings::SOUND_FORMAT, line, |ui| {
        if tracks.len() == 1 && known {
            if let Some(t) = tracks.first() {
                value(
                    ui,
                    &strings::sound_format(&t.codec, t.channels, t.sample_rate),
                    line,
                );
            }
            return;
        }
        // Several tracks are a choice; a stored track the file lacks is named as missing.
        let mut items: Vec<(u32, String)> = tracks
            .iter()
            .enumerate()
            .map(|(n, t)| {
                (
                    n as u32,
                    strings::audio_track(
                        n + 1,
                        &strings::sound_format(&t.codec, t.channels, t.sample_rate),
                    ),
                )
            })
            .collect();
        if !known {
            items.push((stored, strings::track_missing(stored as usize + 1)));
        }
        let width = popup_width(ui, items.iter().map(|i| i.1.as_str()), Size::Small);
        let width = width.min(ui.available_width());
        if let Some(track) = pick(ui, strings::SOUND_FORMAT, width, Some(&stored), &items)
            && (track as usize) < tracks.len()
        {
            change(view, chosen, None, |kind| {
                if let CueKind::Video { sound, .. } = kind {
                    sound.audio_track = track;
                }
            });
        }
        if !known {
            no_value(ui, strings::FIRST_TRACK_PLAYS, line);
        }
    });
}

/// A small pop-up's room round its title: its left inset and its chevrons.
const CLOCK_INSETS: f32 = 40.0;

/// The stage row, as the Mac's: the stage pop-up (each stage with where it goes) taking the
/// row's room, then Monitor, the stage's size and Edit… at its right.
fn stage_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, labels: f32) {
    let store = &view.doc.store;
    let stages = &store.workspace().stages;
    // A stage that is gone reads as none, as the cue plays on none.
    let now = chosen.same(|c| {
        stage_of(&c.kind)
            .flatten()
            .filter(|id| stages.iter().any(|s| s.id == *id))
    });
    let mut items = vec![(None, strings::NO_STAGE.to_owned())];
    items.extend(stages.iter().map(|s| {
        // Where another computer's stage goes is known there only.
        let title = if store.host.is_some() {
            s.name.clone()
        } else {
            strings::stage_title(&s.name, &store.destinations(s))
        };
        (Some(s.id), title)
    }));
    // The stage every shown cue is on, if it is in the workspace: what Monitor and Edit… open.
    let watched = now.flatten();
    let size = watched
        .and_then(|id| stages.iter().find(|s| s.id == id))
        .map(|s| strings::pixel_size(s.width, s.height));
    let video = store.video != Some(false);
    let line = Size::Small.height();
    row(ui, labels, strings::STAGE, line, |ui| {
        let buttons = ctl::Button::new(strings::STAGE_MONITOR)
            .size(Size::Small)
            .fitting(ui)
            .x
            + ctl::Button::new(strings::EDIT_STAGE)
                .size(Size::Small)
                .fitting(ui)
                .x;
        // Its room is kept with no stage, so that choosing one moves nothing.
        let sample = strings::pixel_size(3840, 2160);
        let size = size.unwrap_or_default();
        let size_width = [&sample, &size]
            .map(|s| ctl::text_width(ui, s, Size::Small).ceil() + 4.0)
            .into_iter()
            .fold(0.0, f32::max);
        let width = (ui.available_width() - buttons - size_width - 3.0 * 8.0).max(200.0);
        let free = !view.doc.edit_locked();
        ui.add_enabled_ui(free, |ui| {
            stage_popup(ui, view, chosen, width, now, &items);
        });
        // Watching and opening the editor change no cue: they work in Show Mode too.
        let monitor = ui
            .add_enabled_ui(watched.is_some() && video, |ui| {
                ctl::Button::new(strings::STAGE_MONITOR)
                    .size(Size::Small)
                    .show(ui)
                    .on_hover_text(strings::STAGE_MONITOR_TIP)
            })
            .inner;
        if monitor.clicked()
            && let Some(stage) = watched
        {
            open_monitor(view, stage);
        }
        let left = ui.cursor().left();
        if !size.is_empty() {
            no_value(ui, &size, line);
        }
        let used = ui.cursor().left() - left;
        ui.add_space(size_width + 8.0 - used);
        let edit = ui
            .add_enabled_ui(watched.is_some(), |ui| {
                ctl::Button::new(strings::EDIT_STAGE)
                    .size(Size::Small)
                    .show(ui)
                    .on_hover_text(strings::EDIT_STAGE_NAME)
            })
            .inner;
        if edit.clicked()
            && let Some(stage) = watched
        {
            edit_stage(view, stage);
        }
    });
}

/// What the stage pop-up was asked for.
enum StageChoice {
    Stage(Option<StageId>),
    Settings,
    /// A new stage: empty, or on a route.
    New(Option<OutputRoute>),
}

/// The stage pop-up, as the Mac's: no stage, then the stages under their heading, then what opens
/// the Video settings and what adds a stage that the cues are put on.
fn stage_popup(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    width: f32,
    now: Option<Option<StageId>>,
    items: &[(Option<StageId>, String)],
) {
    let store = &view.doc.store;
    let title = match now {
        None => strings::MIXED,
        Some(now) => (items.iter().find(|(id, _)| *id == now)).map_or("", |(_, t)| t.as_str()),
    };
    let mut asked = None;
    let (response, _) = ctl::popup(ui, title, Some(width), Size::Small, false, |ui| {
        for (at, (id, text)) in items.iter().enumerate() {
            if ctl::menu_choice(ui, now == Some(*id), text).clicked() && now != Some(*id) {
                asked = Some(StageChoice::Stage(*id));
            }
            if at == 0 {
                ctl::menu_separator(ui);
                ui.add_enabled(false, ctl::menu_item(strings::STAGES_HEADING));
            }
        }
        ctl::menu_separator(ui);
        if ctl::menu_choice(ui, false, strings::STAGE_SETTINGS).clicked() {
            asked = Some(StageChoice::Settings);
        }
        let text = strings::STAGE_ADDED_FOR_CUE;
        ctl::submenu(ui, text, |ui| {
            if ui
                .add(ctl::menu_item(strings::settings::ADD_EMPTY_STAGE))
                .clicked()
            {
                asked = Some(StageChoice::New(None));
            }
            let routes = &store.workspace().routes;
            if !routes.is_empty() {
                ctl::menu_separator(ui);
            }
            for route in routes {
                if ui.add(ctl::menu_item(store.route_title(route))).clicked() {
                    asked = Some(StageChoice::New(Some(route.clone())));
                }
            }
        });
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, strings::STAGE);
        info.current_text_value = Some(title.to_owned());
        info
    });
    match asked {
        None => {}
        Some(StageChoice::Stage(stage)) => {
            set(view, chosen, |_| CueProperty::Stage { value: stage });
        }
        Some(StageChoice::Settings) => {
            let page = Action::SettingsPage(settings::Page::Video);
            view.out.push(Do::Act(page));
        }
        Some(StageChoice::New(route)) => {
            let stages = &store.workspace().stages;
            let stage = settings::video::new_stage(stages, route.as_ref());
            let value = Some(stage.id);
            let index = stages.len();
            let mut commands = vec![Command::AddStage { index, stage }];
            commands.extend(
                chosen
                    .iter()
                    .map(|cue| crate::cues::set(cue.id, CueProperty::Stage { value })),
            );
            view.edit(Command::Transaction { commands });
        }
    }
}

/// Opens the stage's monitor window, or brings it to the front; a refusal is said.
fn open_monitor(view: &mut View<'_>, stage: StageId) {
    view.out.push(Do::Ask(
        Request::SetStageMonitor { stage, open: true },
        Box::new(move |app, key, answer| {
            if let Err(failure) = answer
                && let Some(doc) = app.client.doc_mut(key)
            {
                doc.notice(strings::failure(&failure));
            }
        }),
    ));
}

/// Opens the stage's editor.
fn edit_stage(view: &mut View<'_>, stage: StageId) {
    view.win.settings.open_stage(stage);
}

fn patch_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, video: bool, labels: f32) {
    let patches = &view.doc.store.workspace().patches;
    let now = chosen.same(|c| patch_of(&c.kind).flatten());
    let gone = now
        .flatten()
        .is_some_and(|id| !patches.iter().any(|p| p.id == id));
    let mut items: Vec<(Option<PatchId>, String)> = patches
        .iter()
        .map(|p| {
            let name = match p.name.as_str() {
                "" => strings::settings::UNTITLED_PATCH,
                name => name,
            };
            (Some(p.id), name.to_owned())
        })
        .collect();
    let mut rules = Vec::new();
    // Only a Video or Mic cue can play its sound nowhere.
    if video {
        rules.push(items.len());
        items.push((None, strings::IO_PATCH_NONE.to_owned()));
    }
    if gone && let Some(id) = now.flatten() {
        rules.push(items.len());
        items.push((Some(id), strings::PATCH_GONE.to_owned()));
    }
    let line = Size::Small.height();
    let shared = now
        .flatten()
        .filter(|id| patches.iter().any(|p| p.id == *id));
    let outputs = |to: Option<PatchId>| {
        to.and_then(|id| patches.iter().find(|p| p.id == id))
            .map_or(0, |p| p.outputs.len())
    };
    row(ui, labels, strings::OUTPUT_PATCH, line, |ui| {
        let edit = ctl::Button::new(strings::EDIT_PATCH).size(Size::Small);
        let edit_width = edit.fitting(ui).x;
        let width = (ui.available_width() - edit_width - 8.0).max(200.0);
        let name = strings::OUTPUT_PATCH;
        let picked = pick_ruled(ui, name, width, Size::Small, now.as_ref(), &items, &rules);
        if let Some(to) = picked
            && to.is_none_or(|id| patches.iter().any(|p| p.id == id))
        {
            change(view, chosen, None, |kind| match kind {
                CueKind::Audio { patch, .. } => {
                    if let Some(to) = to {
                        *patch = to;
                    }
                }
                CueKind::Video { sound, .. } => {
                    let inputs = u32::MAX;
                    first_levels(sound.patch, &mut sound.levels, outputs(to), inputs);
                    sound.patch = to;
                }
                CueKind::Mic {
                    patch,
                    levels,
                    channels,
                    ..
                } => {
                    first_levels(*patch, levels, outputs(to), u32::from(*channels));
                    *patch = to;
                }
                _ => {}
            });
        }
        let clicked = ui
            .add_enabled_ui(shared.is_some(), |ui| edit.show(ui))
            .inner
            .clicked();
        if clicked && let Some(id) = shared {
            view.win.settings.open_patch(id);
        }
    });
    if let Some(patch) = shared {
        ask_devices(view);
        let devices = &view.win.inspector.devices;
        let open = view
            .doc
            .store
            .status
            .as_ref()
            .map_or(&[][..], |s| &s.outputs[..]);
        let theirs = view.doc.is_remote();
        let none = Vec::new();
        let listed = devices.listed.as_ref().or(theirs.then_some(&none));
        if let (Some(listed), Some(mappings)) = (listed, &devices.mappings)
            && let Some((text, dim)) = output_format(patch, mappings, listed, open, theirs)
        {
            row(ui, labels, strings::OUTPUT_FORMAT, 16.0, |ui| {
                let look = Look::from(ui);
                let colour = if dim { look.label_dim } else { look.label };
                let galley = ctl::truncated(ui, &text, Size::Small, ui.available_width(), colour);
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(galley.size().x + 4.0, 16.0),
                    egui::Sense::hover(),
                );
                ui.painter().galley(
                    egui::pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
                    galley,
                    colour,
                );
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
            });
        }
    }
}

/// A Video or Mic cue made while the workspace had no patch has no levels: with its first patch it
/// takes the patch's defaults, as a new cue would, or it would play silent.
fn first_levels(was: Option<PatchId>, levels: &mut CueLevels, outputs: usize, inputs: u32) {
    if was.is_none() && levels.outputs.is_empty() && levels.crosspoints.is_empty() {
        *levels = crate::cues::levels_from(outputs, inputs);
    }
}

/// This machine's devices and where each patch plays, for the output-format line.
#[derive(Default)]
pub(super) struct Devices {
    listed: Option<Vec<DeviceEntry>>,
    mappings: Option<Vec<PatchMappingEntry>>,
    /// The open devices' states and the warning count when last asked: a device that comes,
    /// goes or is lost changes where the patches play, so they are asked again.
    asked: Option<(Vec<(String, OutputState)>, usize)>,
}

/// Asks the engine for the devices and the patches' mappings once, and again when a device
/// comes, goes or changes state, or the warnings change (InspectorViewController.swift:750).
fn ask_devices(view: &mut View<'_>) {
    let now = (
        view.doc.store.status.as_ref().map_or_else(Vec::new, |s| {
            s.outputs
                .iter()
                .map(|o| (o.name.clone(), o.state))
                .collect()
        }),
        view.doc.store.warnings.len(),
    );
    if view.win.inspector.devices.asked.as_ref() == Some(&now) {
        return;
    }
    view.win.inspector.devices.asked = Some(now);
    // Another computer's show never plays on this one's devices.
    if !view.doc.is_remote() {
        view.out.push(Do::Ask(
            Request::ListDevices,
            Box::new(|app, key, answer| {
                if let Ok(body) = answer
                    && let Some(ResultData::Devices { devices, .. }) = body.data
                    && let Some(window) = app.window_mut(key)
                {
                    window.inspector.devices.listed = Some(devices);
                }
            }),
        ));
    }
    view.out.push(Do::Ask(
        Request::ListPatchMappings,
        Box::new(|app, key, answer| {
            if let Ok(body) = answer
                && let Some(ResultData::PatchMappings { patches }) = body.data
                && let Some(window) = app.window_mut(key)
            {
                window.inspector.devices.mappings = Some(patches);
            }
        }),
    ));
}

/// The output-format line under the patch, as the Mac's (InspectorIO.swift:456 and :510): the
/// outputs and rate of the device `patch` plays on here, dimmed "not connected" for a device
/// missing or lost, dimmed "no device" for a patch with none here; `None` for a patch the
/// engine has not named, whose row is left out. `theirs`: another computer's show, of whose device
/// only that it is not connected is told.
fn output_format(
    patch: PatchId,
    mappings: &[PatchMappingEntry],
    listed: &[DeviceEntry],
    open: &[OutputStatus],
    theirs: bool,
) -> Option<(String, bool)> {
    let entry = mappings.iter().find(|e| e.patch == patch)?;
    let gone =
        |state: Option<OutputState>| matches!(state, Some(OutputState::Lost | OutputState::Failed));
    // A device the patch names that is not listed, or is listed lost, is not connected; one
    // listed and only not open yet is the device, its outputs from the list.
    let (device, missing) = match &entry.resolution {
        Some(WireResolution::DeviceMissing { device, .. }) => {
            match listed.iter().find(|d| d.name == *device) {
                Some(d) if !gone(d.state) => (Some(device.as_str()), false),
                _ => (None, true),
            }
        }
        Some(
            WireResolution::Mapped { device, .. } | WireResolution::ChannelsMissing { device, .. },
        ) if !device.is_empty() => (Some(device.as_str()), false),
        _ => (None, false),
    };
    let up = device.and_then(|name| open.iter().find(|o| o.name == name));
    if missing || gone(up.map(|o| o.state)) {
        return Some((strings::OUTPUT_FORMAT_NOT_CONNECTED.to_owned(), true));
    }
    if theirs {
        return None;
    }
    let outputs = up.map(|o| o.channels).filter(|&n| n > 0).or_else(|| {
        device.and_then(|name| {
            listed
                .iter()
                .find(|d| d.name == name)
                .map(|d| d.output_channels)
        })
    });
    let rate = up.map(|o| o.sample_rate).filter(|&r| r > 0);
    if outputs.is_none() && rate.is_none() {
        return Some((strings::OUTPUT_FORMAT_NO_DEVICE.to_owned(), true));
    }
    Some((strings::output_format(outputs, rate), false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(patch: PatchId, resolution: Option<WireResolution>) -> PatchMappingEntry {
        PatchMappingEntry {
            patch,
            mapping: None,
            resolution,
        }
    }

    fn listed(name: &str, outputs: u32, state: Option<OutputState>) -> DeviceEntry {
        DeviceEntry {
            name: name.to_owned(),
            output_channels: outputs,
            is_default: false,
            buffer_frames: 512,
            state,
            primary: false,
        }
    }

    fn up(name: &str, state: OutputState, channels: u32, rate: u32) -> OutputStatus {
        OutputStatus {
            name: name.to_owned(),
            state,
            primary: false,
            sample_rate: rate,
            channels,
            block_frames: None,
            latency_ms: None,
        }
    }

    /// A Video cue's first patch brings levels, or its movie would play silent; levels it has, and
    /// a change of patch, are left alone.
    #[test]
    fn a_first_patch_brings_its_levels() {
        let mut levels = crate::cues::levels_from(0, 0);
        first_levels(None, &mut levels, 2, u32::MAX);
        assert_eq!((levels.outputs.len(), levels.crosspoints.len()), (2, 2));
        let had = levels.clone();
        first_levels(None, &mut levels, 8, u32::MAX);
        assert_eq!(levels, had);
        let mut silent = crate::cues::levels_from(0, 0);
        first_levels(Some(PatchId(uuid::Uuid::nil())), &mut silent, 2, 1);
        assert_eq!(silent, crate::cues::levels_from(0, 0));
    }

    /// Each of the Mac's cases: an open device's outputs and rate, one listed and not open yet
    /// by its outputs alone, a lost or unlisted one not connected, none here, and a patch the
    /// engine has not named left out.
    #[test]
    fn the_output_format_line_reads_the_device_a_patch_plays_on() {
        let patch = PatchId(uuid::Uuid::from_u128(1));
        let mapped = |device: &str| {
            Some(WireResolution::Mapped {
                device: device.to_owned(),
                channels: vec![0, 1],
            })
        };
        let missing = |device: &str| {
            Some(WireResolution::DeviceMissing {
                device: device.to_owned(),
                reason: None,
            })
        };
        let desk = [listed("Desk", 8, Some(OutputState::Up))];
        let open = [up("Desk", OutputState::Up, 2, 48_000)];
        let line = |r, l: &[DeviceEntry], o: &[OutputStatus]| {
            output_format(patch, &[entry(patch, r)], l, o, false)
        };
        assert_eq!(
            line(mapped("Desk"), &desk, &open),
            Some(("2 outputs, 48 kHz".to_owned(), false))
        );
        assert_eq!(
            line(
                mapped("Desk"),
                &desk,
                &[up("Desk", OutputState::Opening, 0, 0)]
            ),
            Some(("8 outputs".to_owned(), false))
        );
        let not_connected = Some((strings::OUTPUT_FORMAT_NOT_CONNECTED.to_owned(), true));
        assert_eq!(
            line(
                mapped("Desk"),
                &desk,
                &[up("Desk", OutputState::Lost, 2, 48_000)]
            ),
            not_connected
        );
        assert_eq!(line(missing("Gone"), &desk, &[]), not_connected);
        assert_eq!(
            line(missing("Desk"), &desk, &[]),
            Some(("8 outputs".to_owned(), false))
        );
        assert_eq!(
            line(Some(WireResolution::Unmapped), &desk, &open),
            Some((strings::OUTPUT_FORMAT_NO_DEVICE.to_owned(), true))
        );
        assert_eq!(output_format(patch, &[], &desk, &open, false), None);
        let theirs = |r| output_format(patch, &[entry(patch, r)], &[], &[], true);
        assert_eq!(theirs(mapped("Desk")), None);
        assert_eq!(theirs(Some(WireResolution::Unmapped)), None);
        assert_eq!(theirs(missing("Desk")), not_connected);
        assert_eq!(
            strings::output_format(Some(1), Some(44_100)),
            "1 output, 44.1 kHz"
        );
    }
}
