// SPDX-License-Identifier: GPL-3.0-or-later

//! I/O: the file a cue plays, the patch its sound plays to and, for a Video or Text cue, the
//! stage its picture is drawn on.

use eframe::egui::Ui;
use openlab_core::{CueKind, CueProperty, PatchId, StageId, VideoClock};

use super::{Chosen, basics, change, label, pick, set};
use crate::strings;
use crate::ui::window::View;

const LABELS: f32 = 90.0;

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
    ui.add_enabled_ui(free, |ui| {
        if !text {
            ui.horizontal(|ui| basics::file(ui, view, chosen, LABELS));
            format_rows(ui, view, chosen);
        }
        if video || text {
            stage_row(ui, view, chosen);
        }
        if video {
            ui.horizontal(|ui| {
                label(ui, LABELS, strings::VIDEO_CLOCK);
                let items = [
                    (VideoClock::Video, strings::CLOCK_VIDEO.to_owned()),
                    (VideoClock::Audio, strings::CLOCK_AUDIO.to_owned()),
                ];
                let now = chosen.same(|c| match &c.kind {
                    CueKind::Video { sound, .. } => sound.clock,
                    _ => VideoClock::Video,
                });
                if let Some(clock) = pick(ui, strings::VIDEO_CLOCK, 200.0, now.as_ref(), &items) {
                    change(view, chosen, None, |kind| {
                        if let CueKind::Video { sound, .. } = kind {
                            sound.clock = clock;
                        }
                    });
                }
            });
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
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        patch_row(ui, view, chosen, video);
    });
}

fn format_rows(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    if chosen.many() {
        return;
    }
    let cue = chosen.first();
    let store = &view.doc.store;
    let Some(media) = store.durations.get(&cue.id) else {
        return;
    };
    if let Some(picture) = &media.picture {
        ui.horizontal(|ui| {
            label(ui, LABELS, strings::FORMAT);
            ui.label(strings::picture_format(picture));
        });
    }
    if let Some(format) = &media.audio_file {
        ui.horizontal(|ui| {
            label(ui, LABELS, strings::FORMAT);
            ui.label(strings::sound_format(
                &format.codec,
                format.channels,
                format.sample_rate,
            ));
        });
    }
    let tracks = &media.audio_tracks;
    if tracks.is_empty() {
        return;
    }
    let stored = match &cue.kind {
        CueKind::Video { sound, .. } => sound.audio_track,
        _ => 0,
    };
    let known = (stored as usize) < tracks.len();
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::SOUND_FORMAT);
        if tracks.len() == 1 && known {
            if let Some(t) = tracks.first() {
                ui.label(strings::sound_format(&t.codec, t.channels, t.sample_rate));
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
            ui.label(strings::FIRST_TRACK_PLAYS);
        }
    });
}

fn stage_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let workspace = view.doc.store.workspace();
    let stages = &workspace.stages;
    // A stage that is gone reads as none, as the cue plays on none.
    let now = chosen.same(|c| {
        stage_of(&c.kind)
            .flatten()
            .filter(|id| stages.iter().any(|s| s.id == *id))
    });
    let mut items = vec![(None, strings::NO_STAGE.to_owned())];
    items.extend(stages.iter().map(|s| (Some(s.id), s.name.clone())));
    let size = now
        .flatten()
        .and_then(|id| stages.iter().find(|s| s.id == id))
        .map(|s| strings::pixel_size(s.width, s.height));
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::STAGE);
        if let Some(stage) = pick(ui, strings::STAGE, 220.0, now.as_ref(), &items) {
            set(view, chosen, |_| CueProperty::Stage { value: stage });
        }
        if let Some(size) = size {
            ui.label(size);
        }
    });
}

fn patch_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, video: bool) {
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
    ui.horizontal(|ui| {
        label(ui, LABELS, strings::OUTPUT_PATCH);
        if let Some(to) = pick(ui, strings::OUTPUT_PATCH, 260.0, now.as_ref(), &items)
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
    });
    if let Some(patch) = now
        .flatten()
        .and_then(|id| patches.iter().find(|p| p.id == id))
    {
        ui.horizontal(|ui| {
            label(ui, LABELS, "");
            ui.label(strings::patch_outputs(patch.outputs.len()));
        });
    }
}
