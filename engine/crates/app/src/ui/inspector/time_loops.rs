// SPDX-License-Identifier: GPL-3.0-or-later

//! Time & Loops: where an Audio or Video cue's media starts and ends, its slices and how often
//! each plays, and its built-in fades, on the left as fields and on the right in a picture of
//! its sound.

use std::collections::HashMap;
use std::num::NonZeroU32;

use eframe::egui::{self, Rect, RichText, Ui, vec2};
use openlab_core::protocol::{
    ErrorCode, MAX_WAVEFORM_BUCKETS, ProgressItem, Request, ResultData, TransportAction,
    WaveformData, WireProblem,
};
use openlab_core::{Command, Cue, CueId, CueKind, CurveType, FadeCurve, MediaRef, PlayCount};

use super::{Chosen, Entry, change, entry, label, popup_width, tick_sized};
use crate::slices::{self, Change, Seen};
use crate::store::Store;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::Look;
use crate::ui::waveform::{self, Event, Marks, Wave};
use crate::ui::window::{Do, View};
use crate::{cues, strings, times};
use openlab_core::{MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE};

/// The left column, as the macOS app's: its labels, fields and radio buttons, and the gap to
/// the timeline.
const SIDE: f32 = 180.0;
const LABELS: f32 = 60.0;
const TIME_FIELD: f32 = 100.0;
const COUNT_FIELD: f32 = 50.0;
const CHOICE: f32 = 105.0;
const NOTE_WIDTH: f32 = 170.0;
const BATCH_NOTE_WIDTH: f32 = 360.0;
const GAP: f32 = 12.0;
/// The rows' spacing under the timeline, the button row's height, the timeline's least.
const SPACING: f32 = 4.0;
const BUTTONS: f32 = 20.0;
const LEAST_WAVE: f32 = 80.0;
/// The icon buttons under the timeline and their drawings.
const GLYPH_BUTTON: f32 = 24.0;
const GLYPH: f32 = 15.0;

/// The picture's peaks and marks, for the cue shown.
#[derive(Default)]
pub struct WaveState {
    cue: Option<CueId>,
    /// The sound drawn: another file, length or track of the cue's starts the picture afresh.
    sound: Option<Sound>,
    marks: Marks,
    peaks: Option<Box<WaveformData>>,
    /// How often the engine refused to read them, its queue being full.
    refused: u32,
    /// The engine could not read them.
    failed: bool,
    /// The slice whose count is being typed: the time of its marker, `None` for the last.
    count: Option<Option<f64>>,
    /// The points clicked and sent to the engine that it has not yet reported, oldest first.
    seeks: Vec<f64>,
    /// The engine's last report of the cue's progress, and the position line it leaves drawn.
    heard: Option<ProgressItem>,
    shown: Option<f64>,
}

/// How many times a refused read is asked for again.
const MOST_REFUSED: u32 = 3;

/// The sound a picture draws: its file and length, and which of a movie's tracks.
#[derive(Clone, PartialEq)]
struct Sound {
    file: Option<MediaRef>,
    length: Option<f64>,
    track: Option<u32>,
}

/// The sound of the cue's file: `None` with no file or length, and for a movie without any.
fn sound(store: &Store, cue: &Cue) -> Option<Sound> {
    let media = store.durations.get(&cue.id)?;
    let heard = matches!(cue.kind, CueKind::Audio { .. }) || !media.audio_tracks.is_empty();
    heard.then(|| Sound {
        file: cue.kind.media().cloned(),
        length: media.file,
        track: media.audio_track,
    })
}

/// How near a reported position must be to a clicked one to be that click's.
const SAME_POINT: f64 = 0.05;
/// The most clicks remembered while the engine catches up.
const MOST_SEEKS: usize = 16;

/// The click's line is kept while the cue stands at it and goes once the engine reports the cue
/// anywhere else (playing on, loaded elsewhere, a click it ignored); a report of an earlier
/// click is late, not the cue moved on. Returns the position line to draw: none while a late
/// report would draw it away from the click.
fn follow_reports(
    insertion: &mut Option<f64>,
    seeks: &mut Vec<f64>,
    at: Option<f64>,
) -> Option<f64> {
    let (Some(at), Some(clicked)) = (at, *insertion) else {
        return at;
    };
    let reported = seeks.iter().rposition(|t| (t - at).abs() < SAME_POINT);
    match reported {
        Some(i) => {
            seeks.drain(..=i);
        }
        None => seeks.clear(),
    }
    if (clicked - at).abs() < SAME_POINT {
        return Some(at);
    }
    if reported.is_some() && !seeks.is_empty() {
        return None;
    }
    *insertion = None;
    Some(at)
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
    let at = times::parse(text).ok_or(strings::BAD_TIME)?;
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

/// The number of times each cue last played, while its window is open: a show stores one number,
/// so a cue set to loop for ever has lost it, and Play gives it back.
#[derive(Default)]
pub struct Counts(HashMap<CueId, NonZeroU32>);

impl Counts {
    fn see(&mut self, cue: &Cue) {
        if let Some(PlayCount::Times(n)) = seen(cue).map(|s| s.last) {
            self.0.insert(cue.id, n);
        }
    }

    fn of(&self, cue: CueId) -> NonZeroU32 {
        self.0.get(&cue).copied().unwrap_or(NonZeroU32::MIN)
    }
}

/// While it loops the count stands at the cue's last, greyed, ready for when it plays that many
/// times again.
fn count_field_text(count: PlayCount, last: NonZeroU32) -> String {
    match count {
        PlayCount::Endless => last.to_string(),
        n => waveform::count_text(n),
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    // As the edits not answered yet leave it: a marker dragged again is where it was let go.
    let Some(now) = seen(&view.win.sent.cue(view.out, cue)) else {
        return;
    };
    let free = !view.doc.edit_locked();
    if view.win.inspector.wave.cue != Some(cue.id) {
        view.win.inspector.wave = WaveState {
            cue: Some(cue.id),
            ..WaveState::default()
        };
    }
    if chosen.many() {
        // Several cues: their shared choices alone, without a picture of any one file.
        ui.vertical(|ui| {
            ui.set_width(SIDE);
            ui.add_enabled_ui(free, |ui| {
                left(ui, view, chosen, &now);
            });
        });
        return;
    }
    // A still has no timeline: its tab is the picture's note, then its fades, typed.
    if still(&view.doc.store, cue) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let field = Size::Regular.field_height();
        let height = (ui.available_height() - 2.0 * (field + SPACING)).max(LEAST_WAVE);
        let size = vec2(ui.available_width(), height);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let mut events = picture(ui, view, chosen, &now, rect, free);
        ui.add_space(SPACING);
        ui.add_enabled_ui(free, |ui| {
            line(ui, field, |ui| fades(ui, view, chosen, &now, &mut events));
        });
        ui.add_space(SPACING);
        ui.add_enabled_ui(free, |ui| {
            line(ui, field, |ui| still_fades(ui, view, chosen))
        });
        apply(view, chosen, events);
        return;
    }
    // The timeline takes the height the two rows under it leave, at least its least.
    let rows = BUTTONS + Size::Regular.field_height() + 2.0 * SPACING;
    let height = (ui.available_height() - rows).max(LEAST_WAVE);
    let mut events = Vec::new();
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.vertical(|ui| {
            ui.set_width(SIDE);
            ui.set_height(height);
            ui.add_enabled_ui(free, |ui| left(ui, view, chosen, &now));
        });
        let size = vec2(ui.available_width(), height);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        events = picture(ui, view, chosen, &now, rect, free);
    });
    ui.add_space(SPACING);
    ui.add_enabled_ui(free, |ui| buttons(ui, view, chosen, &now, &mut events));
    ui.add_space(SPACING);
    ui.add_enabled_ui(free, |ui| {
        line(ui, Size::Regular.field_height(), |ui| {
            ui.add_space(SIDE + GAP);
            fades(ui, view, chosen, &now, &mut events);
        });
    });
    apply(view, chosen, events);
}

/// The trims, then how often the cue plays (or the note that each slice has its own count),
/// then a Video cue's keep-last-frame box.
fn left(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, now: &Seen) {
    ui.spacing_mut().item_spacing.y = 8.0;
    if !chosen.many() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            label(ui, LABELS, strings::TRIM_START);
            entry(
                ui,
                view,
                chosen,
                strings::START_TIME,
                |c| seen(c).map(|s| times::precise(s.start)).unwrap_or_default(),
                start,
                Entry::new(TIME_FIELD).right(),
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            label(ui, LABELS, strings::TRIM_END);
            let store = &view.doc.store;
            entry(
                ui,
                view,
                chosen,
                strings::END_TIME,
                |c| end_text(store, c),
                end,
                Entry::new(TIME_FIELD).right(),
            );
        });
    }
    // The one count is for cues with no slices: a sliced cue's are its slices' own.
    let whole: Vec<&Cue> = {
        let sent = |c: &Cue| seen(&view.win.sent.cue(view.out, c));
        let sliced = |c: &Cue| sent(c).is_some_and(|s| !s.slices.is_empty());
        chosen.iter().filter(|c| !sliced(c)).collect()
    };
    if whole.len() < chosen.iter().count() && !chosen.many() {
        hold(ui, view, chosen, now);
        note(ui, view, strings::SLICES_NOTE, NOTE_WIDTH);
    } else {
        ui.add_enabled_ui(!whole.is_empty(), |ui| {
            plays(ui, view, Chosen::new(&whole).unwrap_or(chosen));
        });
        hold(ui, view, chosen, now);
        if whole.len() < chosen.iter().count() {
            note(ui, view, strings::SLICED_KEEP_COUNTS, BATCH_NOTE_WIDTH);
        }
    }
}

/// A Video cue's tick that keeps the last frame up; an Audio cue has none.
fn hold(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, now: &Seen) {
    if now.hold.is_some() {
        let holds = |c: &Cue| seen(c).and_then(|s| s.hold) == Some(true);
        if let Some(on) = tick_sized(ui, chosen, strings::HOLD_AT_END, Size::Regular, holds) {
            edit(view, chosen, Change::Hold(on));
        }
    }
}

/// How often the media plays: a set number of times, or for ever.
fn plays(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    for cue in chosen.iter() {
        view.win.inspector.counts.see(cue);
    }
    let counts = &view.win.inspector.counts;
    let texts: HashMap<CueId, String> = chosen
        .iter()
        .filter_map(|c| Some((c.id, count_field_text(seen(c)?.last, counts.of(c.id)))))
        .collect();
    let endless = chosen.same(|c| seen(c).map(|s| s.last == PlayCount::Endless));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let on = endless == Some(Some(false));
        if choice(ui, on, strings::PLAY_TIMES).clicked() && !on {
            let counts = &view.win.inspector.counts;
            let commands = chosen.iter().filter_map(|cue| {
                let endless = seen(cue).is_some_and(|s| s.last == PlayCount::Endless);
                let play = Change::PlayCount(PlayCount::Times(counts.of(cue.id)));
                endless
                    .then(|| cues::change(cue, |kind| slices::apply(&play, kind)))
                    .flatten()
            });
            if let Some(command) = cues::all(commands.collect()) {
                view.out.push(Do::Edit(command, None));
            }
        }
        ui.add_enabled_ui(endless != Some(Some(true)), |ui| {
            entry(
                ui,
                view,
                chosen,
                strings::PLAY_TIMES,
                |c| texts.get(&c.id).cloned().unwrap_or_default(),
                count,
                Entry::new(COUNT_FIELD).right(),
            );
        });
    });
    line(ui, Size::Regular.line(), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let on = endless == Some(Some(true));
        if choice(ui, on, strings::PLAY_ENDLESS).clicked() && !on {
            edit(view, chosen, Change::PlayCount(PlayCount::Endless));
        }
        let look = view.look;
        let colour = if ui.is_enabled() {
            look.label_dim
        } else {
            look.faint
        };
        let (rect, _) = ui.allocate_exact_size(
            vec2(COUNT_FIELD, Size::Regular.line()),
            egui::Sense::hover(),
        );
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            strings::ENDLESS_MARK,
            ctl::font(Size::Regular),
            colour,
        );
    });
}

fn note(ui: &mut Ui, view: &View<'_>, words: &str, width: f32) {
    let colour = view.look.label_dim;
    ui.scope(|ui| {
        ui.set_max_width(width);
        ui.label(
            RichText::new(words)
                .font(ctl::font(Size::Small))
                .color(colour),
        );
    });
}

/// A row of controls `height` high, centred on its line: egui's own rows are at least the
/// theme's control height.
fn line<R>(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_height(height);
            add(ui)
        },
    )
    .inner
}

/// A still's fade lengths, typed: it has no timeline to drag them on.
fn still_fades(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    ui.spacing_mut().item_spacing.x = 6.0;
    let look = view.look;
    for rising in [true, false] {
        let (words, name) = if rising {
            (strings::STILL_FADE_IN, strings::STILL_FADE_IN)
        } else {
            (strings::STILL_FADE_OUT, strings::STILL_FADE_OUT)
        };
        ctl::label(ui, words, ctl::font(Size::Small), look.label_dim, None);
        entry(
            ui,
            view,
            chosen,
            name,
            move |c| {
                seen(c)
                    .map(|s| {
                        times::precise(if rising {
                            s.fade_in.duration
                        } else {
                            s.fade_out.duration
                        })
                    })
                    .unwrap_or_default()
            },
            move |store, cue, text| {
                let length = times::parse(text).ok_or(strings::BAD_TIME)?;
                let change = Change::Fades {
                    fade_in: rising.then_some(length),
                    fade_out: (!rising).then_some(length),
                    curve: None,
                };
                commit(store, cue, Ok(change))
            },
            Entry::short().right(),
        );
    }
}

/// A radio button in the column of play choices, as wide as the macOS app's.
fn choice(ui: &mut Ui, on: bool, text: &str) -> egui::Response {
    let response = ctl::radio(ui, on, text);
    let rest = CHOICE - response.rect.width();
    if rest > 0.0 {
        ui.add_space(rest);
    }
    response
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

/// What the rate changes by for each point the pointer goes up, as the macOS app's.
const RATE_STEP: f64 = 0.01;

/// The cue as it was at the press, its rate dragged `up` points.
fn rate_dragged(began: &CueKind, up: f64) -> CueKind {
    let mut kind = began.clone();
    if let Some(at) = slices::seen(began) {
        let to = ((at.rate + up * RATE_STEP) * 1000.0).round() / 1000.0;
        let to = to.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE);
        slices::apply(&Change::Rate(to), &mut kind);
    }
    kind
}

/// The rate the file plays at and whether it keeps its pitch there.
fn rate(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let store = &view.doc.store;
    let stills = chosen.iter().any(|c| still(store, c));
    ui.add_enabled_ui(!stills, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let look = view.look;
        let colour = if ui.is_enabled() {
            look.label_dim
        } else {
            look.faint
        };
        ctl::label(ui, strings::RATE, ctl::font(Size::Small), colour, None);
        // A drag under way shows what it made, not the answers to its earlier moves.
        let held = view.win.inspector.scrubbed(ui, chosen.first().id);
        let field = entry(
            ui,
            view,
            chosen,
            strings::PLAYBACK_RATE,
            move |c| {
                seen(held.as_ref().filter(|h| h.id == c.id).unwrap_or(c))
                    .map(|s| slices::rate_text(s.rate))
                    .unwrap_or_default()
            },
            set_rate,
            Entry::new(COUNT_FIELD).centred(),
        );
        // Dragged up and down too (QLab 5, manual p. 179), for one cue; a still's is off.
        if chosen.all().len() == 1 {
            super::scrub::number(ui, view, chosen, (&field, strings::RATE), rate_dragged);
        }
        ui.add_space(6.0 - 4.0);
        let keeps = |c: &Cue| seen(c).is_some_and(|s| s.keep_pitch);
        if let Some(on) = tick_sized(ui, chosen, strings::KEEP_PITCH, Size::Regular, keeps) {
            edit(view, chosen, Change::KeepPitch(on));
        }
    });
}

/// The field a slice's count is typed in, over the count in the picture (`at`), as the macOS
/// app's: it goes when it loses the keys.
fn slice_count(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, which: Option<f64>, at: Rect) {
    let shown = seen(&view.win.sent.cue(view.out, chosen.first())).and_then(|s| {
        Some(waveform::count_text(match which {
            Some(t) => {
                s.slices
                    .iter()
                    .find(|m| (m.time - t).abs() < 1e-9)?
                    .play_count
            }
            None => s.last,
        }))
    });
    let shown = shown.unwrap_or_default();
    let field = Entry::new(waveform::COUNT_WIDTH).small().centred();
    let place = Rect::from_center_size(
        at.center(),
        vec2(waveform::COUNT_WIDTH, Size::Small.field_height()),
    );
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(place));
    let response = entry(
        &mut child,
        view,
        chosen,
        strings::SLICE_COUNT,
        |_| shown.clone(),
        move |store, cue, text| {
            let n = slices::play_count(&text.replace('\u{221e}', "inf"))?;
            let change = match which {
                Some(t) => Change::SliceCount(t, n),
                None => Change::PlayCount(n),
            };
            commit(store, cue, Ok(change))
        },
        field,
    );
    let state = &mut view.win.inspector.wave;
    if response.lost_focus() {
        state.count = None;
    } else if !ui.memory(|m| m.has_focus(response.id)) {
        response.request_focus();
        crate::ui::cue_list::select_all(ui.ctx(), response.id);
    }
}

fn picture(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    now: &Seen,
    rect: Rect,
    free: bool,
) -> Vec<Event> {
    let cue = chosen.first();
    let store = &view.doc.store;
    let file = file_length(store, cue);
    let sound = sound(store, cue);
    // Each report is taken once, as it comes: the last one is still in the store while a click
    // is on its way to the engine.
    let report = store.progress.get(&cue.id).copied();
    let state = &mut view.win.inspector.wave;
    if report != state.heard {
        state.heard = report;
        let at = report.and_then(|p| p.position);
        state.shown = follow_reports(&mut state.marks.insertion, &mut state.seeks, at);
    }
    let position = state.shown;
    if sound != state.sound {
        state.sound = sound;
        state.peaks = None;
        state.failed = false;
        state.refused = 0;
    }
    let sounds = state.sound.is_some();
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
        empty: empty_words(store, cue, view.win.inspector.wave.failed),
    };
    // The peaks for the stretch shown at this width. Each read decodes a whole file and the engine
    // queues a few: one is out at a time, and what is shown when it comes back is asked for then.
    // None in Show Mode, whose show must not pay for it; who may only view another computer's show
    // sees them too.
    let state = &view.win.inspector.wave;
    if sounds
        && !view.doc.notes_locked()
        && !state.failed
        && !view.win.inspector.wave_reading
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
            view.win.inspector.wave_reading = true;
            ask(view, (cue.id, a, b, buckets));
        }
    }
    let events = wave.show(ui, rect);
    let typing = view.win.inspector.wave.count;
    if free
        && let Some((which, at)) = typing.and_then(|w| wave.count_rect(rect, w).map(|at| (w, at)))
    {
        slice_count(ui, view, chosen, which, at);
    } else if typing.is_some() {
        view.win.inspector.wave.count = None;
    }
    if view.win.inspector.wave.peaks.is_none() {
        view.win.inspector.wave.peaks = peaks;
    }
    let broken = store.problems(cue.id).iter().any(|p| !p.lets_play());
    for event in &events {
        if let Event::Seek(t) = event
            && !broken
        {
            let seeks = &mut view.win.inspector.wave.seeks;
            seeks.push(t.max(0.0));
            if seeks.len() > MOST_SEEKS {
                seeks.remove(0);
            }
            let seek = TransportAction::Seek {
                cue: cue.id,
                position: *t,
            };
            view.out.push(Do::Transport(vec![seek]));
        }
    }
    events
}

/// What the picture says while it draws no waves: nothing while the file is being read, as the
/// waves are drawn in when they come.
fn empty_words(store: &Store, cue: &Cue, failed: bool) -> &'static str {
    let missing = store.problems(cue.id).iter().any(|p| {
        matches!(
            p,
            WireProblem::MediaMissing { .. } | WireProblem::MediaUnsupported { .. }
        )
    });
    if cue.kind.media().is_none() {
        strings::NO_FILE
    } else if still(store, cue) {
        strings::WAVEFORM_STILL
    } else if missing {
        strings::WAVEFORM_MISSING
    } else if failed {
        strings::WAVEFORM_FAILED
    } else {
        ""
    }
}

fn ask(view: &mut View<'_>, (cue, start, end, buckets): (CueId, f64, f64, u32)) {
    let sound = view.win.inspector.wave.sound.clone();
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
            window.inspector.wave_reading = false;
            let state = &mut window.inspector.wave;
            if state.cue != Some(cue) || state.sound != sound {
                return;
            }
            match answer {
                Ok(body) => {
                    if let Some(ResultData::Waveform(data)) = body.data {
                        state.peaks = Some(data);
                    }
                }
                Err(why)
                    if why.code() == Some(ErrorCode::CommandRefused)
                        && state.refused < MOST_REFUSED =>
                {
                    state.refused += 1;
                }
                Err(_) => state.failed = true,
            }
        }),
    ));
}

/// The row under the timeline: the slice buttons under the left column, the zoom, rewind and
/// preview buttons at the right.
fn buttons(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    now: &Seen,
    events: &mut Vec<Event>,
) {
    let cue = chosen.first();
    let file = file_length(&view.doc.store, cue);
    let marks = last_marks(events, view.win.inspector.wave.marks);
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
    line(ui, BUTTONS, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let half = (SIDE - 6.0) / 2.0;
        let slice_button = |ui: &mut Ui, text: &str, enabled: bool| {
            ui.add_enabled_ui(enabled, |ui| {
                ctl::Button::new(text)
                    .size(Size::Small)
                    .bezel(ctl::Bezel::Textured)
                    .width(half)
                    .show(ui)
            })
            .inner
            .clicked()
        };
        if slice_button(ui, strings::DELETE_SLICES, !now.slices.is_empty()) {
            events.push(Event::Change(Change::ClearSlices));
            events.push(Event::Marks(Marks {
                section: None,
                ..marks
            }));
        }
        // A section puts a marker at each of its edges: the button says so.
        let new = if marks.section.is_some() {
            strings::NEW_SLICES
        } else {
            strings::NEW_SLICE
        };
        let placed = marks.insertion.is_some() || marks.section.is_some();
        if slice_button(ui, new, placed)
            && let Some(event) = wave.new_slice()
        {
            events.push(event);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let previewing = view.doc.store.is_previewing(cue.id);
            let (icon, name) = if previewing {
                (Icon::Stop, strings::STOP_PREVIEW)
            } else {
                (Icon::Running, strings::PREVIEW)
            };
            if glyph(ui, icon, name, true) {
                let action = if previewing {
                    TransportAction::StopPreview { cue: Some(cue.id) }
                } else {
                    TransportAction::Preview {
                        cue: cue.id,
                        audition: view.doc.store.always_audition(),
                    }
                };
                view.out.push(Do::Transport(vec![action]));
            }
            if glyph(ui, Icon::ToStart, strings::RESET_PREVIEW, previewing) {
                let action = TransportAction::StopPreview { cue: Some(cue.id) };
                view.out.push(Do::Transport(vec![action]));
            }
            for (icon, name, by) in [
                (Icon::ZoomIn, strings::ZOOM_IN_ABOUT, 0.5),
                (Icon::ZoomOut, strings::ZOOM_OUT_ABOUT, 2.0),
            ] {
                if glyph(ui, icon, name, true)
                    && let Some(range) = wave.zoomed(by, 0.5)
                {
                    events.push(Event::Marks(Marks {
                        view: Some(range),
                        ..marks
                    }));
                }
            }
        });
    });
}

/// One of the timeline's icon buttons: its drawing in the accent colour, as the macOS app's
/// toolbar-style buttons draw theirs; a click, when it is on.
fn glyph(ui: &mut Ui, icon: Icon, name: &str, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        let response = ctl::Button::new("")
            .size(Size::Small)
            .bezel(ctl::Bezel::Textured)
            .width(GLYPH_BUTTON)
            .show(ui);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
        let look = Look::from(&*ui);
        let colour = if enabled {
            look.accent
        } else {
            // Off, it is dim but can still be read, as the Mac's in each appearance.
            look.accent
                .gamma_multiply(if look.dark { 0.5 } else { 0.35 })
        };
        let side = GLYPH;
        icons::draw(
            &ctl::crisp(ui),
            Rect::from_center_size(response.rect.center(), vec2(side, side)),
            icon,
            colour,
        );
        response.on_hover_text(name).clicked()
    })
    .inner
}

/// The marks as the picture or a button last left them.
fn last_marks(events: &[Event], now: Marks) -> Marks {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::Marks(m) => Some(*m),
            _ => None,
        })
        .unwrap_or(now)
}

/// The row under the buttons: the rate and its pitch box, then the built-in fades and their
/// curve.
fn fades(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    now: &Seen,
    events: &mut Vec<Event>,
) {
    let file = file_length(&view.doc.store, chosen.first());
    rate(ui, view, chosen);
    ui.add_space(14.0 - ui.spacing().item_spacing.x);
    ui.spacing_mut().item_spacing.x = 6.0;
    let has = now.has_fades();
    let mark = if has { ctl::Tick::On } else { ctl::Tick::Off };
    if ctl::check(ui, mark, strings::BUILT_IN_FADES, Size::Regular).clicked() {
        let length = if has { 0.0 } else { now.fades_on(file) };
        events.push(Event::Change(Change::Fades {
            fade_in: Some(length),
            fade_out: Some(length),
            curve: None,
        }));
    }
    ui.add_enabled_ui(has, |ui| fade_shape(ui, now, events));
}

/// The shape of both built-in fades: straight lines, a custom curve or the curve the show
/// stores, and for an Audio cue whether they are kept at the trims. A Video cue's take the
/// stored curve.
fn fade_shape(ui: &mut Ui, now: &Seen, events: &mut Vec<Event>) {
    let shapes = now.shape.is_some();
    let shape = now.shape.as_ref().and_then(|s| s.as_ref());
    let stored =
        (shape.is_none() && now.fade_in.curve != FadeCurve::Linear).then_some(now.fade_in.curve);
    let linear = strings::fade_curve(FadeCurve::Linear);
    let custom = strings::curve_type(CurveType::Custom);
    let shown = match (shape, stored) {
        (Some(s), _) if s.rising.kind == CurveType::Custom => custom,
        (None, Some(curve)) => strings::fade_curve(curve),
        _ => linear,
    };
    let mut items = vec![linear];
    if shapes {
        items.push(custom);
    }
    if let Some(curve) = stored {
        items.push(strings::fade_curve(curve));
    }
    if shapes {
        items.push(strings::FADES_TO_TRIMS);
    }
    let width = popup_width(ui, items.iter().copied(), Size::Regular);
    let locked = shape.is_none_or(|s| s.lock);
    let look = Look::from(&*ui);
    let (response, picked) = ctl::popup(ui, shown, Some(width), Size::Regular, false, |ui| {
        // The menu as wide as the button, inside its own margins.
        let width = width - 12.0;
        ui.set_min_width(width);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut picked = None;
        if fade_item(ui, width, shown == linear, linear, &look) {
            picked = Some(FadeItem::Linear);
        }
        if shapes && fade_item(ui, width, shown == custom, custom, &look) {
            picked = Some(FadeItem::Custom);
        }
        if let Some(curve) = stored {
            let name = strings::fade_curve(curve);
            if fade_item(ui, width, shown == name, name, &look) {
                picked = Some(FadeItem::Stored);
            }
        }
        if shapes {
            ui.separator();
            if fade_item(ui, width, locked, strings::FADES_TO_TRIMS, &look) {
                picked = Some(FadeItem::Lock);
            }
        }
        picked
    });
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, strings::FADE_SHAPE);
        info.current_text_value = Some(shown.to_owned());
        info
    });
    match picked.flatten() {
        Some(FadeItem::Linear) if shape.is_none() && stored.is_some() => {
            events.push(Event::Change(Change::Fades {
                fade_in: None,
                fade_out: None,
                curve: Some(FadeCurve::Linear),
            }));
        }
        Some(FadeItem::Linear) if shape.is_some_and(|s| s.rising.kind != CurveType::Linear) => {
            events.push(Event::Change(Change::FadeKind(CurveType::Linear)));
        }
        Some(FadeItem::Custom) if shown != custom => {
            events.push(Event::Change(Change::FadeKind(CurveType::Custom)));
        }
        Some(FadeItem::Lock) => events.push(Event::Change(Change::FadeLock(!locked))),
        _ => {}
    }
}

/// What the built-in fades' pop-up offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FadeItem {
    Linear,
    Custom,
    Stored,
    Lock,
}

/// A menu item with a tick while it is the one shown (or, for the lock, while it is on).
fn fade_item(ui: &mut Ui, width: f32, on: bool, text: &str, look: &Look) -> bool {
    let width = width.max(ctl::text_width(ui, text, Size::Regular) + 30.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 22.0), egui::Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 3.0, look.accent);
    }
    let ink = if response.hovered() {
        egui::Color32::WHITE
    } else {
        look.text
    };
    if on {
        ui.painter().text(
            egui::pos2(rect.left() + 10.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            "\u{2713}",
            ctl::font(Size::Regular),
            ink,
        );
    }
    ui.painter().text(
        egui::pos2(rect.left() + 22.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        ctl::font(Size::Regular),
        ink,
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::MenuItem, true, on, text));
    if response.clicked() {
        ui.close();
    }
    response.clicked()
}

/// What the picture and the buttons asked for, done.
fn apply(view: &mut View<'_>, chosen: Chosen<'_>, events: Vec<Event>) {
    for event in events {
        match event {
            Event::Change(change) => edit(view, chosen, change),
            Event::Refused(why) => view.out.push(Do::Refuse(why.to_owned())),
            Event::Marks(m) => view.win.inspector.wave.marks = m,
            Event::Count(which) => view.win.inspector.wave.count = Some(which),
            Event::Seek(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clicks_line_stays_until_the_cue_is_reported_somewhere_else() {
        let mut line = Some(9.0);
        let mut seeks = vec![9.0];
        // Idle: nothing reported, the line stays.
        assert_eq!(follow_reports(&mut line, &mut seeks, None), None);
        assert_eq!(line, Some(9.0));
        // Reported at the click: kept, and the click is heard.
        assert_eq!(
            follow_reports(&mut line, &mut seeks, Some(9.01)),
            Some(9.01)
        );
        assert_eq!((line, seeks.len()), (Some(9.0), 0));
        // Played on past it: the line goes.
        assert_eq!(
            follow_reports(&mut line, &mut seeks, Some(10.5)),
            Some(10.5)
        );
        assert_eq!(line, None);
    }

    #[test]
    fn a_late_report_of_an_earlier_click_keeps_the_newer_line() {
        let mut line = Some(20.0);
        let mut seeks = vec![5.0, 20.0];
        // The engine reports the first click while the second is on its way: no line drawn.
        assert_eq!(follow_reports(&mut line, &mut seeks, Some(5.0)), None);
        assert_eq!((line, seeks.clone()), (Some(20.0), vec![20.0]));
    }
}
