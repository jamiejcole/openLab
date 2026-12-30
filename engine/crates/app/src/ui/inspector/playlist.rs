// SPDX-License-Identifier: GPL-3.0-or-later

//! A Playlist group's own tab: shuffle and loop, whether its children crossfade and over how long,
//! the curve of the one that leaves and of the one that arrives, and one graph of both, with the
//! chosen point's time and level at the foot of the column. With several playlists selected what
//! differs reads mixed, an edit sets that alone on each, and the graph is drawn while every
//! crossfade is on and their curves are alike.

use eframe::egui::{self, Align, Id, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};
use openlab_core::{
    Command, CrossfadeSide, Cue, CueKind, CueProperty, CurveType, GroupMode, PlaylistCrossfade,
};

use super::{Chosen, Entry, entry, pick, set};
use crate::ui::controls::{self as ctl, Size};
use crate::ui::curve::{self, Change, Choice, End, Graph, Phase, Side};
use crate::ui::theme::Look;
use crate::ui::window::{Do, View};
use crate::{cues, strings, times};

/// The column of controls, and the room between it and the graph.
const COLUMN: f32 = 336.0;
const GAP: f32 = 12.0;
/// The words before a row's control.
const LABEL: f32 = 112.0;
const FIELD: f32 = 112.0;
/// The highest a row is.
const ROW: f32 = 24.0;
/// The rows' middles from the top of the tab (the two ticks, the time, the two curves) and the
/// top of the foot's row, which else ends at the tab's foot: as the Mac lays them out, and as
/// close as they go in the least inspector, whose window the Mac grows instead.
const EASY: [f32; 5] = [7.0, 34.0, 64.0, 92.0, 118.0];
const TIGHT: [f32; 5] = [7.0, 29.0, 53.0, 77.0, 92.0];

/// The rows for a tab `height` high.
fn rows(height: f32) -> [f32; 5] {
    let need = |[.., foot]: [f32; 5]| foot + ROW;
    let short = ((need(EASY) - height) / (need(EASY) - need(TIGHT))).clamp(0.0, 1.0);
    let mut rows = EASY;
    for (row, tight) in rows.iter_mut().zip(TIGHT) {
        *row += (tight - *row) * short;
    }
    rows
}

fn crossfade_of(cue: &Cue) -> PlaylistCrossfade {
    match &cue.kind {
        CueKind::Group { crossfade, .. } => (**crossfade).clone(),
        _ => PlaylistCrossfade::default(),
    }
}

fn side_of(crossfade: &PlaylistCrossfade, rising: bool) -> &CrossfadeSide {
    if rising {
        &crossfade.fade_in
    } else {
        &crossfade.fade_out
    }
}

fn side_mut(crossfade: &mut PlaylistCrossfade, rising: bool) -> &mut CrossfadeSide {
    if rising {
        &mut crossfade.fade_in
    } else {
        &mut crossfade.fade_out
    }
}

/// The edit `change` makes to a cue's own crossfade, the rest of it kept; none if nothing does.
fn changed(cue: &Cue, change: impl FnOnce(&mut PlaylistCrossfade)) -> Option<Command> {
    let now = crossfade_of(cue);
    let mut new = now.clone();
    change(&mut new);
    (new != now && super::is_playlist(cue))
        .then(|| cues::set(cue.id, CueProperty::Crossfade { value: new }))
}

/// Makes `change` to the crossfade of every playlist chosen, as one undo step; the steps of one
/// drag (`join`) are one too.
fn send(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    join: Option<String>,
    change: impl Fn(&mut PlaylistCrossfade),
) {
    let commands = chosen.iter().filter_map(|cue| changed(cue, &change));
    if let Some(command) = cues::all(commands.collect()) {
        view.out.push(Do::Edit(command, join));
    }
}

fn playlist_of(cue: &Cue) -> (bool, bool) {
    match cue.kind {
        CueKind::Group {
            mode: GroupMode::Playlist { loop_, shuffle },
            ..
        } => (loop_, shuffle),
        _ => (false, false),
    }
}

/// A part of the tab at `rect`, laid out from the left, or to the right edge.
fn part<R>(ui: &mut Ui, rect: Rect, right: bool, add: impl FnOnce(&mut Ui) -> R) -> R {
    let layout = if right {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    };
    let builder = UiBuilder::new().max_rect(rect).layout(layout);
    ui.scope_builder(builder, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        add(ui)
    })
    .inner
}

/// The room of a row whose middle is `middle` under `top`, from `left` for `width`.
fn row(top: f32, middle: f32, left: f32, width: f32) -> Rect {
    Rect::from_min_size(pos2(left, top + middle - ROW / 2.0), vec2(width, ROW))
}

/// The words of a row, ending where its control's gap starts.
fn words(ui: &mut Ui, rect: Rect, text: &str, on: bool) {
    let look = Look::from(ui);
    let colour = if on { look.label } else { look.faint };
    part(ui, rect, true, |ui| {
        ctl::label(ui, text, ctl::font(Size::Small), colour, None);
    });
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    // What is shown, and what the next edit starts from, holds the edits not answered yet.
    let sent: Vec<Cue> = chosen
        .iter()
        .map(|c| view.win.sent.cue(view.out, c).into_owned())
        .collect();
    let refs: Vec<&Cue> = sent.iter().collect();
    let Some(mut now) = Chosen::new(&refs) else {
        return;
    };
    // The same fields, typed in, whatever the edits make of the cues.
    now.key = chosen.key;
    tab(ui, view, now);
}

fn tab(ui: &mut Ui, view: &mut View<'_>, now: Chosen<'_>) {
    let room = ui.available_rect_before_wrap();
    let free = !view.doc.edit_locked();
    let on = now.iter().all(|c| crossfade_of(c).on);
    column(ui, view, now, room, free, on);
    let shown = on
        && now.same(|c| crossfade_of(c).fade_out).is_some()
        && now.same(|c| crossfade_of(c).fade_in).is_some();
    if shown {
        graph(ui, view, now, room, free);
        foot(ui, view, now, room, free);
    }
    ui.advance_cursor_after_rect(room);
}

fn column(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, room: Rect, free: bool, on: bool) {
    let (left, top) = (room.left(), room.top());
    let [tick_row, time_row, out_row, in_row, _] = rows(room.height());
    let ticks = row(top, tick_row, left, COLUMN);
    part(ui, ticks, false, |ui| {
        ui.add_enabled_ui(free, |ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let tick = |ui: &mut Ui, name: &str, read: fn(&Cue) -> bool| {
                let now = chosen.same(read);
                let mark = match now {
                    None => ctl::Tick::Mixed,
                    Some(true) => ctl::Tick::On,
                    Some(false) => ctl::Tick::Off,
                };
                let clicked = ctl::check_trailing(ui, mark, name, Size::Small).clicked();
                clicked.then_some(now != Some(true))
            };
            if let Some(shuffle) = tick(ui, strings::PLAYLIST_SHUFFLE, |c| playlist_of(c).1) {
                set(view, chosen, |cue| CueProperty::GroupMode {
                    value: GroupMode::Playlist {
                        loop_: playlist_of(cue).0,
                        shuffle,
                    },
                });
            }
            if let Some(loop_) = tick(ui, strings::PLAYLIST_LOOP, |c| playlist_of(c).0) {
                set(view, chosen, |cue| CueProperty::GroupMode {
                    value: GroupMode::Playlist {
                        loop_,
                        shuffle: playlist_of(cue).1,
                    },
                });
            }
        });
    });

    part(ui, row(top, time_row, left, LABEL), true, |ui| {
        ui.add_enabled_ui(free, |ui| {
            let now = chosen.same(|c| crossfade_of(c).on);
            let mark = match now {
                None => ctl::Tick::Mixed,
                Some(true) => ctl::Tick::On,
                Some(false) => ctl::Tick::Off,
            };
            if ctl::check_trailing(ui, mark, strings::CROSSFADE, Size::Small).clicked() {
                send(view, chosen, None, |c| c.on = now != Some(true));
            }
        });
    });
    let beside = left + LABEL + 8.0;
    part(ui, row(top, time_row, beside, FIELD), false, |ui| {
        ui.add_enabled_ui(free && on, |ui| {
            entry(
                ui,
                view,
                chosen,
                strings::CROSSFADE_TIME,
                |c| times::precise(crossfade_of(c).duration),
                |_, cue, text| {
                    let value = times::parse(text).ok_or(strings::BAD_TIME)?;
                    Ok(changed(cue, |c| c.duration = value))
                },
                Entry::new(FIELD).centred(),
            );
        });
    });
    let reset = row(
        top,
        time_row,
        beside + FIELD + 8.0,
        COLUMN - LABEL - FIELD - 16.0,
    );
    part(ui, reset, false, |ui| {
        ui.add_enabled_ui(free && on, |ui| {
            let button = ctl::Button::new(strings::CROSSFADE_RESET).size(Size::Small);
            if button.show(ui).clicked() {
                for rising in [false, true] {
                    curve::forget(ui.ctx(), side_id(chosen, rising));
                }
                send(view, chosen, None, |c| {
                    *c = PlaylistCrossfade {
                        on: true,
                        ..PlaylistCrossfade::default()
                    };
                });
            }
        });
    });

    let kinds = [
        CurveType::SCurve,
        CurveType::Custom,
        CurveType::Parametric,
        CurveType::Linear,
    ]
    .map(|k| (k, strings::curve_type(k).to_owned()));
    for (rising, middle) in [false, true].into_iter().zip([out_row, in_row]) {
        let (name, short) = if rising {
            (strings::CROSSFADE_IN, strings::CROSSFADE_IN_SHORT)
        } else {
            (strings::CROSSFADE_OUT, strings::CROSSFADE_OUT_SHORT)
        };
        let length = chosen.same(|c| {
            let c = crossfade_of(c);
            let side = side_of(&c, rising);
            (side.end - side.start) * c.duration
        });
        let text = length.map_or_else(
            || name.to_owned(),
            |seconds| strings::crossfade_length(short, seconds),
        );
        words(ui, row(top, middle, left, LABEL), &text, on);
        part(ui, row(top, middle, beside, FIELD), false, |ui| {
            ui.add_enabled_ui(free && on, |ui| {
                let kind = chosen.same(|c| side_of(&crossfade_of(c), rising).shape.kind);
                if let Some(to) = pick(ui, name, FIELD, kind.as_ref(), &kinds) {
                    send(view, chosen, None, |c| side_mut(c, rising).shape.kind = to);
                }
            });
        });
    }
}

/// The id of one curve of the graph of these cues: a drag stays with them.
fn side_id(chosen: Chosen<'_>, rising: bool) -> Id {
    Id::unique(("crossfade", chosen.key, rising))
}

fn span(side: &CrossfadeSide) -> (f64, f64) {
    (side.start, side.end.max(side.start))
}

fn graph(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, room: Rect, free: bool) {
    let area = room.with_min_x(room.left() + COLUMN + GAP);
    let plot = area.shrink(curve::MARGIN);
    if plot.width() < 20.0 || plot.height() < 20.0 {
        return;
    }
    let now = crossfade_of(chosen.first());
    let duration = chosen.same(|c| crossfade_of(c).duration).unwrap_or(0.0);
    let sides = [false, true].map(|rising| (rising, side_id(chosen, rising)));
    let chosen_on = |ctx: &egui::Context| {
        sides.iter().find_map(|(rising, id)| {
            curve::chosen(ctx, *id, &side_of(&now, *rising).shape.points).map(|_| *rising)
        })
    };
    // One press, one curve: the one whose end, point or line is nearest under it.
    let sense = if free {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(area, Id::unique(("crossfade graph", chosen.key)), sense);
    let pressed =
        free && response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
    let at = ui.input(|i| i.pointer.interact_pos()).filter(|_| pressed);
    let mut taken = None;
    if let Some(pos) = at {
        // Where both are as near, the curve already chosen keeps the press.
        let first = chosen_on(ui.ctx()).unwrap_or(false);
        let mut best = f32::INFINITY;
        for rising in [first, !first] {
            let side = side_of(&now, rising);
            let reach = curve::reach(plot, span(side), rising, &side.shape, pos);
            if let Some(far) = reach.filter(|far| *far < best) {
                (best, taken) = (far, Some(rising));
            }
        }
        for (rising, id) in sides {
            if taken != Some(rising) {
                curve::forget(ui.ctx(), id);
            }
        }
    }
    let chosen_side = chosen_on(ui.ctx());
    for (rising, id) in sides {
        let side = side_of(&now, rising);
        let name = if rising {
            strings::CROSSFADE_IN
        } else {
            strings::CROSSFADE_OUT
        };
        let look = view.look;
        let graph = Graph {
            id,
            shape: &side.shape,
            rising,
            duration,
            editable: free,
            name,
            dark: look.dark,
            readout: None,
            side: Some(Side {
                span: span(side),
                colour: if rising { look.blue } else { curve::YELLOW },
                ground: !rising,
                dotted: taken.or(chosen_side).is_some_and(|other| other != rising),
                press: taken == Some(rising),
            }),
        };
        view.win.inspector.take_keys(id);
        if let Some((change, phase)) = graph.show(ui, plot) {
            if phase == Phase::Began {
                view.win.inspector.new_gesture();
            }
            let join = (phase != Phase::Once)
                .then(|| view.win.inspector.gesture_key())
                .flatten();
            send(view, chosen, join, |c| {
                let side = side_mut(c, rising);
                match &change {
                    Change::Points(points) => side.shape.points.clone_from(points),
                    Change::Span(from, to) => (side.start, side.end) = (*from, *to),
                }
            });
        }
    }
    // The keys stay with the graph after any press on it, chosen point or none, as with the Fade's:
    // Delete must not then take the cue. The press was on the ground, so egui drops them on release.
    if response.clicked() || response.drag_stopped() {
        let [(_, out), (_, coming)] = sides;
        let keeper = if chosen_on(ui.ctx()) == Some(true) {
            coming
        } else {
            out
        };
        ui.memory_mut(|m| m.request_focus(keeper));
    }
}

/// A level as its field shows it.
fn percent(v: f64) -> String {
    let text = format!("{:.1}", v * 100.0);
    format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
}

/// Where the choice is: its time across the whole crossfade, and a point's level.
fn place(
    crossfade: &PlaylistCrossfade,
    rising: bool,
    choice: Choice,
) -> Option<(f64, Option<f64>)> {
    let side = side_of(crossfade, rising);
    let (from, to) = span(side);
    match choice {
        Choice::End(End::Start) => Some((from, None)),
        Choice::End(End::Finish) => Some((to, None)),
        Choice::Point(i) => {
            let p = side.shape.points.get(i)?;
            Some((from + (to - from) * p.t, Some(p.v)))
        }
    }
}

/// The side with the choice moved to `t` across the whole crossfade and, for a point, to the level
/// `v`, kept where a drag would keep it; and the point's time in its curve then.
fn moved(side: &mut CrossfadeSide, choice: Choice, t: Option<f64>, v: Option<f64>) -> Option<f64> {
    let (from, to) = span(side);
    match choice {
        Choice::End(end) => {
            (side.start, side.end) = curve::moved_end((from, to), end, t?.clamp(0.0, 1.0));
            None
        }
        Choice::Point(i) => {
            let mut p = *side.shape.points.get(i)?;
            if let Some(t) = t {
                p.t = (t - from) / (to - from).max(curve::GAP);
            }
            if let Some(v) = v {
                p.v = v;
            }
            side.shape.points = curve::moving(i, p, &side.shape.points)?;
            side.shape.points.get(i).map(|p| p.t)
        }
    }
}

/// The chosen point's time and level, or a chosen end's time, at the foot of the column.
fn foot(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, room: Rect, free: bool) {
    // As this frame's edits leave it.
    let now = crossfade_of(&view.win.sent.cue(view.out, chosen.first()));
    let choice = [false, true].into_iter().find_map(|rising| {
        let points = &side_of(&now, rising).shape.points;
        curve::chosen(ui.ctx(), side_id(chosen, rising), points).map(|c| (rising, c))
    });
    let Some((rising, choice)) = choice else {
        return;
    };
    if chosen.same(|c| crossfade_of(c).duration).is_none() {
        return;
    }
    let Some((_, level)) = place(&now, rising, choice) else {
        return;
    };
    let [.., foot_row] = rows(room.height());
    let top = (room.bottom() - ROW).max(room.top() + foot_row);
    let foot = Rect::from_min_size(pos2(room.left(), top), vec2(COLUMN, ROW));
    let ctx = ui.ctx().clone();
    let id = side_id(chosen, rising);
    let time = move |c: &Cue| {
        let c = crossfade_of(c);
        place(&c, rising, choice)
            .map(|(t, _)| times::precise(t * c.duration))
            .unwrap_or_default()
    };
    let level_of = move |c: &Cue| {
        let c = crossfade_of(c);
        place(&c, rising, choice)
            .and_then(|(_, v)| v)
            .map(percent)
            .unwrap_or_default()
    };
    part(ui, foot, false, |ui| {
        ui.add_enabled_ui(free, |ui| {
            let look = Look::from(ui);
            let small = ctl::font(Size::Small);
            ui.spacing_mut().item_spacing.x = 6.0;
            ctl::label(
                ui,
                strings::CROSSFADE_POINT,
                small.clone(),
                look.label,
                None,
            );
            let moving = ctx.clone();
            entry(
                ui,
                view,
                chosen,
                strings::CROSSFADE_POINT_TIME,
                time,
                move |_, cue, text| {
                    if text == time(cue) {
                        return Ok(None);
                    }
                    let seconds = times::parse(text).ok_or(strings::BAD_TIME)?;
                    let duration = crossfade_of(cue).duration;
                    Ok(changed(cue, |c| {
                        if duration > 0.0 {
                            let t = Some(seconds / duration);
                            let side = side_mut(c, rising);
                            if let Some(at) = moved(side, choice, t, None) {
                                curve::choose_at(&moving, id, at);
                            }
                        }
                    }))
                },
                Entry::new(76.0).small(),
            );
            if level.is_none() {
                return;
            }
            ctl::label(ui, strings::CROSSFADE_LEVEL, small, look.label, None);
            let moving = ctx.clone();
            entry(
                ui,
                view,
                chosen,
                strings::CROSSFADE_POINT_LEVEL,
                level_of,
                move |_, cue, text| {
                    if text == level_of(cue) {
                        return Ok(None);
                    }
                    let level: f64 = text
                        .replace('%', "")
                        .trim()
                        .replace(',', ".")
                        .parse()
                        .map_err(|_| strings::BAD_CROSSFADE_LEVEL)?;
                    if !(0.0..=100.0).contains(&level) {
                        return Err(strings::BAD_CROSSFADE_LEVEL);
                    }
                    Ok(changed(cue, |c| {
                        let side = side_mut(c, rising);
                        if let Some(at) = moved(side, choice, None, Some(level / 100.0)) {
                            curve::choose_at(&moving, id, at);
                        }
                    }))
                },
                Entry::new(50.0).small(),
            );
        });
    });
}
