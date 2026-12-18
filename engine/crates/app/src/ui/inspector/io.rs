// SPDX-License-Identifier: GPL-3.0-or-later

//! I/O: the file a cue plays, the patch its sound plays to and, for a Video or Text cue, the
//! stage its picture is drawn on.

use eframe::egui::{self, Ui};
use openlab_core::protocol::Request;
use openlab_core::{CueKind, CueProperty, PatchId, StageId, VideoClock};

use super::{Chosen, basics, change, label_sized, pick, set};
use crate::strings;
use crate::ui::controls::{self as ctl, Size};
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
    ]
    .iter()
    .map(|t| ctl::text_width(ui, t, Size::Small).ceil() + 2.0 * ctl::LABEL_INSET)
    .fold(0.0, f32::max)
}

/// A row of the grid: the label at the right of its column, then what `add` draws.
fn row(ui: &mut Ui, labels: f32, title: &str, height: f32, add: impl FnOnce(&mut Ui)) {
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
fn value(ui: &mut Ui, text: &str, height: f32) {
    let look = Look::from(ui);
    let galley = ctl::truncated(ui, text, Size::Small, ui.available_width(), look.label);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + 4.0, height),
        egui::Sense::hover(),
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
        galley,
        look.label,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

fn patch_of(kind: &CueKind) -> Option<Option<PatchId>> {
    match kind {
        CueKind::Audio { patch, .. } => Some(Some(*patch)),
        CueKind::Video { sound, .. } => Some(sound.patch),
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
    let free = !view.doc.show_mode();
    let labels = labels_width(ui);
    let whole = ui.max_rect();
    ui.add_enabled_ui(free, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        if !text {
            row(ui, labels, strings::FILE, 20.0, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                basics::file_row(ui, view, chosen);
            });
            format_rows(ui, view, chosen, labels);
        }
        if video || text {
            stage_row(ui, view, chosen, labels);
        }
        // A Video cue whose movie has no sound has no patch to choose.
        if text
            || (video
                && !chosen
                    .iter()
                    .all(|c| super::levels::sounds(&view.doc.store, c)))
        {
            return;
        }
        // The rule runs edge to edge of the tab, 12 points from the rows each side.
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
        patch_row(ui, view, chosen, video, labels);
    });
}

fn format_rows(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, labels: f32) {
    let line = Size::Small.height();
    let store = &view.doc.store;
    let video = chosen
        .iter()
        .all(|c| matches!(c.kind, CueKind::Video { .. }));
    let one = (!chosen.many()).then(|| chosen.first());
    let media = one.and_then(|cue| store.durations.get(&cue.id));
    if video {
        let format = match media.and_then(|m| m.picture.as_ref()) {
            Some(picture) => strings::picture_format(picture),
            None if chosen.many() => strings::MIXED.to_owned(),
            None => strings::NOT_READ.to_owned(),
        };
        row(ui, labels, strings::VIDEO_FORMAT, line, |ui| {
            // The clock pop-up keeps its whole title at the row's right; the format takes the rest.
            let clock_width = [strings::CLOCK_VIDEO, strings::CLOCK_AUDIO]
                .iter()
                .map(|t| ctl::text_width(ui, t, Size::Small).ceil())
                .fold(0.0, f32::max)
                + CLOCK_INSETS;
            let room = (ui.available_width() - clock_width - 8.0).max(40.0);
            ui.allocate_ui(egui::vec2(room, line), |ui| value(ui, &format, line));
            let items = [
                (VideoClock::Video, strings::CLOCK_VIDEO.to_owned()),
                (VideoClock::Audio, strings::CLOCK_AUDIO.to_owned()),
            ];
            let now = chosen.same(|c| match &c.kind {
                CueKind::Video { sound, .. } => sound.clock,
                _ => VideoClock::Video,
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(clock) =
                    pick(ui, strings::VIDEO_CLOCK, clock_width, now.as_ref(), &items)
                {
                    change(view, chosen, None, |kind| {
                        if let CueKind::Video { sound, .. } = kind {
                            sound.clock = clock;
                        }
                    });
                }
            });
        });
    } else if chosen.iter().all(|c| c.kind.media().is_some()) {
        let format = match media.and_then(|m| m.audio_file.as_ref()) {
            Some(f) => strings::sound_format(&f.codec, f.channels, f.sample_rate),
            None if chosen.many() => strings::MIXED.to_owned(),
            None => strings::NOT_READ.to_owned(),
        };
        row(ui, labels, strings::FORMAT, 16.0, |ui| {
            value(ui, &format, 16.0)
        });
    }
    let (Some(cue), Some(media)) = (one, media) else {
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
        if let Some(track) = pick(ui, strings::SOUND_FORMAT, 260.0, Some(&stored), &items)
            && (track as usize) < tracks.len()
        {
            change(view, chosen, None, |kind| {
                if let CueKind::Video { sound, .. } = kind {
                    sound.audio_track = track;
                }
            });
        }
        if !known {
            value(ui, strings::FIRST_TRACK_PLAYS, line);
        }
    });
}

/// A small pop-up's room round its title: its left inset and its chevrons.
const CLOCK_INSETS: f32 = 40.0;

/// Where a stage goes, as the stage pop-up says it: each route's display here, a display that
/// is not connected, or that the route has none.
fn destinations(store: &crate::store::Store, stage: &openlab_core::Stage) -> Vec<String> {
    let routes = &store.workspace().routes;
    let mut names: Vec<String> = Vec::new();
    for route in routes {
        if !stage.regions.iter().any(|r| r.route == Some(route.id)) {
            continue;
        }
        let mapping = store
            .routes
            .iter()
            .find(|e| e.route == route.id)
            .and_then(|e| e.mapping.as_ref());
        let name = match mapping {
            Some(m) => store
                .displays
                .iter()
                .find(|d| d.id == m.display)
                .map_or_else(
                    || strings::settings::display_absent(&m.name),
                    |d| d.name.clone(),
                ),
            None => strings::route_no_display(&route.name),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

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
        (
            Some(s.id),
            strings::stage_title(&s.name, &destinations(store, s)),
        )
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
        let size_width = size
            .as_ref()
            .map_or(0.0, |s| ctl::text_width(ui, s, Size::Small).ceil() + 4.0);
        let width = (ui.available_width() - buttons - size_width - 3.0 * 8.0).max(200.0);
        if let Some(stage) = pick(ui, strings::STAGE, width, now.as_ref(), &items) {
            set(view, chosen, |_| CueProperty::Stage { value: stage });
        }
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
        if let Some(size) = &size {
            value(ui, size, line);
        }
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

/// Opens the stage's editor, which is the settings window's here, on the Video page.
fn edit_stage(view: &mut View<'_>, stage: StageId) {
    view.win.settings_open = true;
    view.win.settings_page = crate::ui::settings::Page::Video;
    view.win.settings.stage = Some(stage);
}

fn patch_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, video: bool, labels: f32) {
    let patches = &view.doc.store.workspace().patches;
    let now = chosen.same(|c| patch_of(&c.kind).flatten());
    let gone = now
        .flatten()
        .is_some_and(|id| !patches.iter().any(|p| p.id == id));
    let mut items: Vec<(Option<PatchId>, String)> = patches
        .iter()
        .map(|p| (Some(p.id), p.name.clone()))
        .collect();
    // Only a Video cue can play its sound nowhere.
    if video {
        items.push((None, strings::PATCH_NONE.to_owned()));
    }
    if gone && let Some(id) = now.flatten() {
        items.push((Some(id), strings::PATCH_GONE.to_owned()));
    }
    let line = Size::Small.height();
    let shared = now
        .flatten()
        .filter(|id| patches.iter().any(|p| p.id == *id));
    row(ui, labels, strings::OUTPUT_PATCH, line, |ui| {
        let edit = ctl::Button::new(strings::EDIT_PATCH).size(Size::Small);
        let edit_width = edit.fitting(ui).x;
        let width = (ui.available_width() - edit_width - 8.0).max(200.0);
        if let Some(to) = pick(ui, strings::OUTPUT_PATCH, width, now.as_ref(), &items)
            && to.is_none_or(|id| patches.iter().any(|p| p.id == id))
        {
            change(view, chosen, None, |kind| match kind {
                CueKind::Audio { patch, .. } => {
                    if let Some(to) = to {
                        *patch = to;
                    }
                }
                CueKind::Video { sound, .. } => sound.patch = to,
                _ => {}
            });
        }
        let clicked = ui
            .add_enabled_ui(shared.is_some(), |ui| edit.show(ui))
            .inner
            .clicked();
        if clicked && let Some(id) = shared {
            edit_patch(view, id);
        }
    });
    if let Some(patch) = shared.and_then(|id| patches.iter().find(|p| p.id == id)) {
        row(ui, labels, strings::OUTPUT_FORMAT, 16.0, |ui| {
            value(ui, &strings::patch_outputs(patch.outputs.len()), 16.0);
        });
    }
}

/// Opens the patch's editor, which belongs to the settings window here.
pub fn edit_patch(view: &mut View<'_>, patch: PatchId) {
    view.win.settings_open = true;
    view.win.settings_page = crate::ui::settings::Page::Audio;
    view.win.settings.patch = Some(patch);
}
