// SPDX-License-Identifier: GPL-3.0-or-later

//! Time & Loops: where an Audio or Video cue's media starts and ends, its slices and how often
//! each plays, and its built-in fades, on the left as fields and on the right in a picture of
//! its sound.

use eframe::egui::{self, Rect, RichText, Ui, vec2};
use openlab_core::protocol::{
    MAX_WAVEFORM_BUCKETS, Request, ResultData, TransportAction, WaveformData,
};
use openlab_core::{Command, Cue, CueId, CueKind, CurveType, FadeCurve, PlayCount};

use super::{Chosen, change, label, pick, short, tick, typed};
use crate::slices::{self, Change, Seen};
use crate::store::Store;
use crate::ui::waveform::{self, Event, Marks, Wave};
use crate::ui::window::{Do, View};
use crate::{cues, strings, times};

const SIDE: f32 = 180.0;
const LABELS: f32 = 70.0;
const BAR: f32 = 30.0;
/// The width the bar under the picture needs with the rate in it.
const BAR_WITH_RATE: f32 = 780.0;

/// The picture's peaks and marks, for the cue shown.
#[derive(Default)]
pub struct WaveState {
    cue: Option<CueId>,
    marks: Marks,
    peaks: Option<Box<WaveformData>>,
    /// The peaks asked for and not yet come: cue, stretch and width.
    asked: Option<(CueId, f64, f64, u32)>,
    /// The engine could not read them.
    failed: bool,
    /// The slice whose count is being typed: the time of its marker, `None` for the last.
    count: Option<Option<f64>>,
}

fn seen(cue: &Cue) -> Option<Seen> {
    slices::seen(&cue.kind)
}

fn file_length(store: &Store, cue: &Cue) -> Option<f64> {
    store.durations.get(&cue.id).and_then(|d| d.file)
}

fn edit(view: &mut View<'_>, chosen: Chosen<'_>, change: Change) {
    self::change(view, chosen, None, |kind| slices::apply(&change, kind));
}

/// A typed trim or count.
fn commit(
    store: &Store,
    cue: &Cue,
    change: Result<Change, &'static str>,
) -> Result<Option<Command>, &'static str> {
    let change = change?;
    let _ = store;
    Ok(cues::change(cue, |kind| slices::apply(&change, kind)))
}

fn start(store: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let seen = seen(cue).ok_or(strings::BAD_TIME)?;
    let at = if text.trim().is_empty() {
        0.0
    } else {
        times::parse(text).ok_or(strings::BAD_TIME)?
    };
    let refusal = seen.start_refusal(at, file_length(store, cue));
    commit(store, cue, refusal.map_or(Ok(Change::Start(at)), Err))
}

/// Emptied, or at or past the file's end, the cue plays to the end of its file.
fn end(store: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let seen = seen(cue).ok_or(strings::BAD_TIME)?;
    let file = file_length(store, cue);
    if text.trim().is_empty() {
        return commit(store, cue, Ok(Change::End(None)));
    }
    let at = times::parse(text).ok_or(strings::BAD_TIME)?;
    let refusal = seen.end_refusal(at);
    commit(
        store,
        cue,
        refusal.map_or(Ok(Change::End(Seen::end_value(at, file))), Err),
    )
}

fn end_text(store: &Store, cue: &Cue) -> String {
    seen(cue)
        .and_then(|s| s.end_or(file_length(store, cue)))
        .map(times::precise)
        .unwrap_or_default()
}

/// The count of the cue, or of its last slice: a whole number; 0 only skips a slice after another.
fn count(store: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    let has_slices = seen(cue).is_some_and(|s| !s.slices.is_empty());
    let n = slices::play_count(text)?;
    if n == PlayCount::Skip && !has_slices || n == PlayCount::Endless && !has_slices {
        return Err(strings::BAD_COUNT);
    }
    commit(store, cue, Ok(Change::PlayCount(n)))
}

fn count_field_text(count: PlayCount) -> String {
    match count {
        PlayCount::Endless => String::new(),
        n => waveform::count_text(n),
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let Some(now) = seen(cue) else {
        return;
    };
    let free = !view.doc.show_mode();
    let height = ui.available_height();
    if view.win.inspector.wave.cue != Some(cue.id) {
        view.win.inspector.wave = WaveState {
            cue: Some(cue.id),
            ..WaveState::default()
        };
    }
    // The rate sits in the bar under the picture when that has the room, else under the fields.
    let in_bar = !chosen.many() && ui.available_width() - SIDE >= BAR_WITH_RATE;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(SIDE);
            ui.add_enabled_ui(free, |ui| left(ui, view, chosen, &now, in_bar));
        });
        if chosen.many() {
            return;
        }
        ui.vertical(|ui| {
            let size = vec2(ui.available_width(), (height - BAR - 6.0).max(80.0));
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let events = picture(ui, view, cue, &now, rect, free);
            ui.add_enabled_ui(free, |ui| bar(ui, view, chosen, &now, events, in_bar));
        });
    });
}

fn left(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, now: &Seen, in_bar: bool) {
    let store = &view.doc.store;
    ui.spacing_mut().item_spacing.y = 8.0;
    if !chosen.many() {
        ui.horizontal(|ui| {
            label(ui, LABELS, strings::START_TIME);
            typed(
                ui,
                view,
                chosen,
                strings::START_TIME,
                |c| seen(c).map(|s| times::precise(s.start)).unwrap_or_default(),
                start,
                short,
            );
        });
        ui.horizontal(|ui| {
            label(ui, LABELS, strings::END_TIME);
            typed(
                ui,
                view,
                chosen,
                strings::END_TIME,
                |c| end_text(store, c),
                end,
                short,
            );
        });
    }
    let sliced = chosen
        .iter()
        .any(|c| seen(c).is_some_and(|s| !s.slices.is_empty()));
    if sliced && !chosen.many() {
        ui.label(
            RichText::new(strings::slices(now.slices.len()))
                .size(11.5)
                .color(view.look.dim),
        );
        if let Some(which) = view.win.inspector.wave.count {
            slice_count(ui, view, chosen, which);
        }
    } else {
        let endless = chosen.same(|c| seen(c).map(|s| s.last == PlayCount::Endless));
        ui.horizontal(|ui| {
            ui.add_space(LABELS - 60.0);
            let on = endless == Some(Some(false));
            if ui.radio(on, strings::PLAY_TIMES).clicked() && !on {
                edit(
                    view,
                    chosen,
                    Change::PlayCount(PlayCount::Times(std::num::NonZeroU32::MIN)),
                );
            }
            let enabled = endless != Some(Some(true));
            ui.add_enabled_ui(enabled, |ui| {
                typed(
                    ui,
                    view,
                    chosen,
                    strings::PLAY_TIMES,
                    |c| {
                        seen(c)
                            .map(|s| count_field_text(s.last))
                            .unwrap_or_default()
                    },
                    count,
                    |text| short(text).desired_width(64.0),
                );
            });
        });
        ui.horizontal(|ui| {
            ui.add_space(LABELS - 60.0);
            let on = endless == Some(Some(true));
            if ui.radio(on, strings::PLAY_ENDLESS).clicked() && !on {
                edit(view, chosen, Change::PlayCount(PlayCount::Endless));
            }
        });
    }
    // Where an Audio cue's built-in fades lie: at the trims, or at the file's ends.
    if let Some(shape) = &now.shape {
        let locked = shape.as_ref().is_none_or(|s| s.lock);
        let mut on = locked;
        let tick = egui::Checkbox::new(&mut on, RichText::new(strings::FADES_TO_TRIMS).size(11.5));
        if ui
            .add_enabled(now.has_fades() && !chosen.many(), tick)
            .changed()
        {
            edit(view, chosen, Change::FadeLock(on));
        }
    }
    if !in_bar {
        rate(ui, view, chosen, false);
    }
    if now.hold.is_some() {
        let holds = |c: &Cue| seen(c).and_then(|s| s.hold) == Some(true);
        if let Some(on) = tick(ui, chosen, strings::HOLD_AT_END, holds) {
            edit(view, chosen, Change::Hold(on));
        }
    }
}

/// A Video cue whose file is a still picture: it has no timeline to play at a rate.
fn still(store: &Store, cue: &Cue) -> bool {
    matches!(cue.kind, CueKind::Video { .. })
        && store.durations.get(&cue.id).is_some_and(|d| {
            matches!(
                d.picture,
                Some(openlab_core::video_probe::ProbeReport::Still { .. })
            )
        })
}

fn set_rate(store: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    if still(store, cue) {
        return Ok(None);
    }
    let rate = slices::parse_rate(text)?;
    commit(store, cue, Ok(Change::Rate(rate)))
}

/// The rate the file plays at, and whether it keeps its pitch there: in the bar under the
/// picture, or in the left column when several cues are chosen and there is no picture.
fn rate(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, in_bar: bool) {
    let store = &view.doc.store;
    let stills = chosen.iter().any(|c| still(store, c));
    ui.add_enabled_ui(!stills, |ui| {
        let row = |ui: &mut Ui, view: &mut View<'_>| {
            if in_bar {
                ui.label(RichText::new(strings::RATE).size(11.5));
            } else {
                label(ui, LABELS, strings::RATE);
            }
            typed(
                ui,
                view,
                chosen,
                strings::PLAYBACK_RATE,
                |c| {
                    seen(c)
                        .map(|s| slices::rate_text(s.rate))
                        .unwrap_or_default()
                },
                set_rate,
                |text| short(text).desired_width(if in_bar { 48.0 } else { 64.0 }),
            );
        };
        if in_bar {
            row(ui, view);
        } else {
            ui.horizontal(|ui| row(ui, view));
        }
        let keeps = |c: &Cue| seen(c).is_some_and(|s| s.keep_pitch);
        if let Some(on) = tick(ui, chosen, strings::KEEP_PITCH, keeps) {
            edit(view, chosen, Change::KeepPitch(on));
        }
    });
}

/// The field a slice's count is typed in.
fn slice_count(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, which: Option<f64>) {
    let read = move |c: &Cue| {
        let s = seen(c)?;
        Some(match which {
            Some(t) => {
                s.slices
                    .iter()
                    .find(|m| (m.time - t).abs() < 1e-9)?
                    .play_count
            }
            None => s.last,
        })
    };
    let index = seen(chosen.first()).map_or(0, |s| {
        which.map_or(s.slices.len(), |t| {
            s.slices.iter().filter(|m| m.time < t).count()
        })
    });
    ui.horizontal(|ui| {
        label(ui, LABELS, &strings::slice_plays(index + 1));
        let response = typed(
            ui,
            view,
            chosen,
            strings::SLICE_COUNT,
            move |c| read(c).map(waveform::count_text).unwrap_or_default(),
            move |store, cue, text| {
                let n = slices::play_count(&text.replace('\u{221e}', "inf"))?;
                let change = match which {
                    Some(t) => Change::SliceCount(t, n),
                    None => Change::PlayCount(n),
                };
                commit(store, cue, Ok(change))
            },
            |text| short(text).desired_width(64.0),
        );
        let state = &mut view.win.inspector.wave;
        if response.lost_focus() {
            state.count = None;
        } else if !response.has_focus() {
            response.request_focus();
        }
    });
}

fn picture(
    ui: &mut Ui,
    view: &mut View<'_>,
    cue: &Cue,
    now: &Seen,
    rect: Rect,
    free: bool,
) -> Vec<Event> {
    let store = &view.doc.store;
    let file = file_length(store, cue);
    let audio = matches!(cue.kind, CueKind::Audio { .. });
    let position = store.progress.get(&cue.id).and_then(|p| p.position);
    let id = egui::Id::unique(("waveform", cue.id.0));
    view.win.inspector.take_keys(id);
    let peaks = view.win.inspector.wave.peaks.take();
    let wave = Wave {
        id,
        seen: now,
        file,
        peaks: peaks.as_deref(),
        marks: view.win.inspector.wave.marks,
        position,
        editable: free,
        dark: view.look.dark,
        empty: if cue.kind.media().is_none() {
            strings::NO_FILE
        } else {
            strings::WAVEFORM_WAITING
        },
    };
    // The peaks for the stretch shown at this width.
    let state = &view.win.inspector.wave;
    if audio
        && !state.failed
        && state.asked.is_none()
        && view.bound
        && let Some((a, b)) = wave.view()
    {
        let buckets = (rect.width() as u32).clamp(1, MAX_WAVEFORM_BUCKETS);
        let fresh = peaks.as_ref().is_some_and(|p| {
            let n = p.channels.first().map_or(0, |c| c.min.len() as u32);
            p.cue == cue.id
                && p.start == a
                && (p.end - b.min(p.duration)).abs() < 1e-6
                && n == buckets
        });
        if !fresh {
            let wanted = (cue.id, a, b, buckets);
            view.win.inspector.wave.asked = Some(wanted);
            ask(view, wanted);
        }
    }
    let events = wave.show(ui, rect);
    if view.win.inspector.wave.peaks.is_none() {
        view.win.inspector.wave.peaks = peaks;
    }
    let broken = !store.problems(cue.id).is_empty();
    for event in &events {
        if let Event::Seek(t) = event
            && !broken
        {
            let seek = TransportAction::Seek {
                cue: cue.id,
                position: *t,
            };
            view.out.push(Do::Transport(vec![seek]));
        }
    }
    events
}

fn ask(view: &mut View<'_>, (cue, start, end, buckets): (CueId, f64, f64, u32)) {
    view.out.push(Do::Ask(
        Request::Waveform {
            cue,
            start,
            end,
            buckets,
        },
        Box::new(move |app, key, answer| {
            let Some(window) = app.window_mut(key) else {
                return;
            };
            let state = &mut window.inspector.wave;
            state.asked = None;
            if state.cue != Some(cue) {
                return;
            }
            match answer {
                Ok(body) => {
                    if let Some(ResultData::Waveform(data)) = body.data {
                        state.peaks = Some(data);
                    }
                }
                Err(_) => state.failed = true,
            }
        }),
    ));
}

fn bar(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    now: &Seen,
    mut events: Vec<Event>,
    in_bar: bool,
) {
    let cue = chosen.first();
    let file = file_length(&view.doc.store, cue);
    // The marks as the picture left them, its last word.
    let marks = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::Marks(m) => Some(*m),
            _ => None,
        })
        .unwrap_or(view.win.inspector.wave.marks);
    let wave = Wave {
        id: egui::Id::NULL,
        seen: now,
        file,
        peaks: None,
        marks,
        position: None,
        editable: true,
        dark: true,
        empty: "",
    };
    ui.horizontal(|ui| {
        ui.set_min_height(BAR - 4.0);
        let small = |text: &str| RichText::new(text).size(11.5);
        if ui
            .add_enabled(
                !now.slices.is_empty(),
                egui::Button::new(small(strings::DELETE_SLICES)),
            )
            .clicked()
        {
            events.push(Event::Change(Change::ClearSlices));
            events.push(Event::Marks(Marks {
                section: None,
                ..marks
            }));
        }
        if ui.button(small(strings::NEW_SLICE)).clicked()
            && let Some(event) = wave.new_slice()
        {
            events.push(event);
        }
        ui.separator();
        if in_bar {
            rate(ui, view, chosen, true);
            ui.separator();
        }
        let has = now.has_fades();
        let mut on = has;
        if ui
            .checkbox(&mut on, small(strings::BUILT_IN_FADES))
            .changed()
        {
            let length = if on { now.fades_on(file) } else { 0.0 };
            events.push(Event::Change(Change::Fades {
                fade_in: Some(length),
                fade_out: Some(length),
                curve: None,
            }));
        }
        ui.add_enabled_ui(has, |ui| fade_shape(ui, now, &mut events));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let previewing = view.doc.store.previewing.contains(&cue.id);
            let preview = if previewing {
                strings::STOP_PREVIEW
            } else {
                strings::PREVIEW
            };
            if ui.button(small(preview)).clicked() {
                let action = if previewing {
                    TransportAction::StopPreview { cue: Some(cue.id) }
                } else {
                    TransportAction::Preview { cue: cue.id }
                };
                view.out.push(Do::Transport(vec![action]));
            }
            for (text, by) in [(strings::ZOOM_IN, 0.5), (strings::ZOOM_OUT, 2.0)] {
                if ui
                    .button(small(text))
                    .on_hover_text(if by < 1.0 {
                        strings::ZOOM_IN_ABOUT
                    } else {
                        strings::ZOOM_OUT_ABOUT
                    })
                    .clicked()
                    && let Some(view_range) = wave.zoomed(by, 0.5)
                {
                    events.push(Event::Marks(Marks {
                        view: Some(view_range),
                        ..marks
                    }));
                }
            }
        });
    });
    for event in events {
        match event {
            Event::Change(change) => edit(view, chosen, change),
            Event::Refused(why) => view.out.push(Do::Say(why.to_owned())),
            Event::Marks(m) => view.win.inspector.wave.marks = m,
            Event::Count(which) => view.win.inspector.wave.count = Some(which),
            Event::Seek(_) => {}
        }
    }
}

/// The shape of both built-in fades: straight lines or a custom curve, and whether they are kept
/// to the trims. A Video cue's take the standard curve.
fn fade_shape(ui: &mut Ui, now: &Seen, events: &mut Vec<Event>) {
    let Some(shape) = &now.shape else {
        return;
    };
    let kind = shape.as_ref().map(|s| s.rising.kind);
    let stored = shape
        .is_none()
        .then_some(now.fade_in.curve)
        .filter(|c| *c != FadeCurve::Linear);
    let mut items = vec![
        (
            Some(CurveType::Linear),
            strings::curve_type(CurveType::Linear).to_owned(),
        ),
        (
            Some(CurveType::Custom),
            strings::curve_type(CurveType::Custom).to_owned(),
        ),
    ];
    if stored.is_some() {
        items.push((None, strings::STORED_CURVE.to_owned()));
    }
    let shown = match (kind, stored) {
        (Some(k), _) => Some(k),
        (None, Some(_)) => None,
        (None, None) => Some(CurveType::Linear),
    };
    if let Some(to) = pick(ui, strings::FADE_SHAPE, 110.0, Some(&shown), &items) {
        match to {
            Some(CurveType::Linear) if shape.is_none() => {
                events.push(Event::Change(Change::Fades {
                    fade_in: None,
                    fade_out: None,
                    curve: Some(FadeCurve::Linear),
                }));
            }
            Some(k) => events.push(Event::Change(Change::FadeKind(k))),
            None => {}
        }
    }
}
