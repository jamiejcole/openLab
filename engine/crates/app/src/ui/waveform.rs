// SPDX-License-Identifier: GPL-3.0-or-later

//! The picture of an Audio or Video cue's sound on its Time & Loops tab: the peaks of each
//! channel over a stretch of the file, a ruler of seconds, the trims, the slice markers with the
//! count of each slice, the built-in fades and where the cue is playing. Handles are dragged and
//! let go to change them; a click puts the position line there, a drag marks a section.

use eframe::egui::{
    self, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, Response, Role, Sense, Shape,
    Stroke, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{WAVEFORM_PEAK_SCALE, WaveformData};
use openlab_core::{BuiltInFadeShape, CurvePoint, CurveType, FadeCueCurve, FadeCurve, PlayCount};

use super::curve;
use crate::slices::{Change, MIN_LENGTH, Seen, round_ms};

const RULER: f32 = 18.0;
/// The trim handles' flags: this wide in the ruler.
const HANDLE: f32 = 8.0;
/// The band along the bottom where each slice's count is drawn, and each count's width there.
const COUNT_BAND: f32 = 16.0;
pub const COUNT_WIDTH: f32 = 50.0;
/// Where the fades' envelope runs: inside the waves by this much at the top and bottom.
const FADE_INSET: f32 = 3.0;
const GRAB: f32 = 5.0;
/// How far up or down a marker is dragged to take it away.
const TEAR: f32 = 40.0;
/// The least stretch a zoom shows.
const LEAST_VIEW: f64 = 0.05;

/// Where the operator has put the position line and a section, and the stretch shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Marks {
    pub insertion: Option<f64>,
    pub section: Option<(f64, f64)>,
    pub view: Option<(f64, f64)>,
    /// The fade point last pressed, which Delete removes: its side (rising) and its time, so it
    /// stays the same point when the points are replaced by an undo or another client.
    pub point: Option<(bool, f64)>,
}

/// A handle being dragged, and where it is now.
#[derive(Clone, Debug, PartialEq)]
enum Drag {
    Start(f64),
    End(f64),
    Slice {
        from: f64,
        to: f64,
        out: bool,
    },
    FadeIn(f64),
    FadeOut(f64),
    Point {
        rising: bool,
        points: Vec<CurvePoint>,
        index: usize,
    },
    Section(f64, f64),
}

pub enum Event {
    Change(Change),
    Refused(&'static str),
    Seek(f64),
    /// A slice's count is to be typed: the time of the marker that ends it, or `None` for the last.
    Count(Option<f64>),
    Marks(Marks),
}

pub struct Wave<'a> {
    pub id: Id,
    pub seen: &'a Seen,
    /// The file's length, once known.
    pub file: Option<f64>,
    pub peaks: Option<&'a WaveformData>,
    pub marks: Marks,
    /// Where the cue is playing.
    pub position: Option<f64>,
    pub editable: bool,
    pub dark: bool,
    /// What the picture says while it has no length to show.
    pub empty: &'a str,
}

pub fn count_text(count: PlayCount) -> String {
    match count {
        PlayCount::Times(n) => n.to_string(),
        PlayCount::Skip => "0".to_owned(),
        PlayCount::Endless => "\u{221e}".to_owned(),
    }
}

impl Wave<'_> {
    /// The stretch shown: what was zoomed to, or the whole file.
    pub fn view(&self) -> Option<(f64, f64)> {
        let whole = (0.0, self.file.or(self.seen.end)?.max(LEAST_VIEW));
        Some(self.marks.view.unwrap_or(whole))
    }

    pub fn zoomed(&self, by: f64, anchor: f64) -> Option<(f64, f64)> {
        let (a, b) = self.view()?;
        let whole = self.file.unwrap_or(b);
        let length = ((b - a) * by).clamp(LEAST_VIEW, whole.max(LEAST_VIEW));
        let at = a + (b - a) * anchor;
        let start = (at - length * anchor).clamp(0.0, (whole - length).max(0.0));
        Some((start, start + length))
    }

    pub fn show(&self, ui: &mut Ui, rect: Rect) -> Vec<Event> {
        let mut events = Vec::new();
        let response = ui.interact(rect, self.id, Sense::click_and_drag());
        // While there is nothing to draw, a screen reader is told why.
        let name = match self.view() {
            Some(_) => crate::strings::WAVEFORM.to_owned(),
            None if self.empty.is_empty() => crate::strings::WAVEFORM.to_owned(),
            None => format!("{}: {}", crate::strings::WAVEFORM, self.empty),
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Image, self.editable, &name));
        let Some((a, b)) = self.view() else {
            // No length to show: the ruler empty, the waves' ground with why in its middle.
            let waves = Rect::from_min_max(pos2(rect.left(), rect.top() + RULER), rect.max);
            let ruler = Rect::from_min_max(rect.min, pos2(rect.right(), waves.top()));
            ui.painter()
                .rect_filled(ruler, 0, Colours::of(self.dark).ruler);
            ui.painter().rect_filled(waves, 0, WAVE_GROUND);
            ui.painter().text(
                waves.center(),
                Align2::CENTER_CENTER,
                self.empty,
                FontId::proportional(11.0),
                Color32::from_gray(209),
            );
            return events;
        };
        let waves = Rect::from_min_max(pos2(rect.left(), rect.top() + RULER), rect.max);
        let x = |t: f64| rect.left() + ((t - a) / (b - a)) as f32 * rect.width();
        let t_at = |px: f32| a + f64::from((px - rect.left()) / rect.width().max(1.0)) * (b - a);
        let drag_id = self.id.with("drag");
        let mut drag: Option<Drag> = ui.data(|d| d.get_temp(drag_id));
        if self.editable {
            self.input(ui, &response, waves, &x, &t_at, &mut drag, &mut events);
        }
        if self.chosen_point().is_some() && !super::curve::keeps_keys(ui, response.id) {
            events.push(Event::Marks(Marks {
                point: None,
                ..self.marks
            }));
        }
        self.zoom_and_pan(ui, &response, &t_at, &mut events);
        match &drag {
            Some(d) => {
                ui.data_mut(|m| m.insert_temp(drag_id, d.clone()));
            }
            None => ui.data_mut(|m| m.remove::<Drag>(drag_id)),
        }
        // As the marks will be: what was just chosen holds Delete at once.
        let marked = events.iter().rev().find_map(|e| match e {
            Event::Marks(m) => Some(m.point.is_some()),
            _ => None,
        });
        let chosen = marked.unwrap_or_else(|| self.chosen_point().is_some());
        super::curve::holds_keys(ui, response.id, chosen, false);
        self.paint(ui, rect, waves, (a, b), drag.as_ref());
        events
    }

    /// Where the fade-in starts and ends and the fade-out starts and ends: only while the
    /// built-in fades are on, as only then are they drawn and dragged.
    fn fade_ends(&self) -> Option<(f64, f64, f64, f64)> {
        if !self.seen.has_fades() {
            return None;
        }
        let (from, to) = self.seen.fade_span(self.file)?;
        Some((
            from,
            from + self.seen.fade_in.duration,
            to - self.seen.fade_out.duration,
            to,
        ))
    }

    /// An Audio cue's built-in fades' own shape: the one stored, or straight lines while none
    /// is and the fades take the linear curve, so a point can be put on them.
    fn shape(&self) -> Option<BuiltInFadeShape> {
        match self.seen.shape.as_ref()? {
            Some(shape) => Some(shape.clone()),
            None if self.seen.fade_in.curve == FadeCurve::Linear => Some(crate::slices::straight()),
            None => None,
        }
    }

    /// What a press at `origin` takes hold of: a fade's handle along the top, a fade's point, a trim
    /// or marker, a new point on a fade's line, else a section of the file; nothing on a slice's
    /// count.
    fn press_at(
        &self,
        origin: Pos2,
        waves: Rect,
        x: &dyn Fn(f64) -> f32,
        t_at: &dyn Fn(f32) -> f64,
    ) -> Option<Drag> {
        let seen = self.seen;
        let near = |t: f64| (origin.x - x(t)).abs() <= GRAB;
        let top = waves.top() + FADE_INSET;
        let handle = |t: f64| Pos2::new(x(t), top).distance(origin) <= GRAB + 2.0;
        if let Some((_, fade_in, fade_out, _)) = self.fade_ends()
            && origin.y < waves.top() + 12.0
        {
            if handle(fade_in) {
                return Some(Drag::FadeIn(fade_in));
            }
            if handle(fade_out) {
                return Some(Drag::FadeOut(fade_out));
            }
        }
        if let Some(point) = self.point_at(origin, waves, x, false) {
            return Some(point);
        }
        if near(seen.start) {
            return Some(Drag::Start(seen.start));
        }
        if let Some(end) = seen.end_or(self.file).filter(|e| near(*e)) {
            return Some(Drag::End(end));
        }
        if let Some(mark) = seen.slices.iter().find(|m| near(m.time)) {
            return Some(Drag::Slice {
                from: mark.time,
                to: mark.time,
                out: false,
            });
        }
        if let Some(point) = self.point_at(origin, waves, x, true) {
            return Some(point);
        }
        if self.count_at(origin, waves, x).is_some() {
            return None;
        }
        let t = t_at(origin.x).max(0.0);
        Some(Drag::Section(t, t))
    }

    #[allow(clippy::too_many_arguments)]
    fn input(
        &self,
        ui: &mut Ui,
        response: &Response,
        waves: Rect,
        x: &dyn Fn(f64) -> f32,
        t_at: &dyn Fn(f32) -> f64,
        drag: &mut Option<Drag>,
        events: &mut Vec<Event>,
    ) {
        if response.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            response.request_focus();
            *drag = self.press_at(origin, waves, x, t_at);
            if let Some(Drag::Point {
                rising,
                points,
                index,
            }) = drag
            {
                events.push(Event::Marks(Marks {
                    point: points.get(*index).map(|p| (*rising, p.t)),
                    ..self.marks
                }));
            }
        }
        if let Some(pointer) = response
            .interact_pointer_pos()
            .filter(|_| response.dragged())
        {
            let t = round_ms(t_at(pointer.x).max(0.0));
            let file = self.file.unwrap_or(f64::INFINITY);
            match drag {
                Some(Drag::Start(at)) => *at = self.seen.start_near(t, self.file),
                Some(Drag::End(at)) => *at = self.seen.end_near(t, file),
                Some(Drag::Slice { from, to, out }) => {
                    *to = self.seen.marker_near(*from, t, self.file);
                    *out = pointer.y < waves.top() - TEAR || pointer.y > waves.bottom() + TEAR;
                }
                Some(Drag::FadeIn(at)) => *at = t,
                Some(Drag::FadeOut(at)) => *at = t,
                Some(Drag::Section(_, b)) => *b = t.min(file),
                Some(Drag::Point {
                    rising,
                    points,
                    index,
                }) => {
                    if let Some((from, fade_in, fade_out, to)) = self.fade_ends() {
                        let (left, right) = if *rising {
                            (from, fade_in)
                        } else {
                            (fade_out, to)
                        };
                        let span = (right - left).max(1e-6);
                        let p = CurvePoint {
                            t: (t_at(pointer.x) - left) / span,
                            v: f64::from(
                                (waves.bottom() - FADE_INSET - pointer.y)
                                    / (waves.height() - 2.0 * FADE_INSET).max(1.0),
                            ),
                        };
                        if let Some(moved) = curve::moving(*index, p, points) {
                            *points = moved;
                        }
                    }
                }
                None => {}
            }
        }
        if response.drag_stopped()
            && let Some(done) = drag.take()
        {
            self.commit(done, events);
        }
        if response.clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            response.request_focus();
            let t = round_ms(t_at(pointer.x).max(0.0));
            // A press on a fade's point or line takes or adds a point, and one on a slice's count is
            // for typing it (a double-click): neither moves the cue nor places the line.
            if let Some(point @ Drag::Point { .. }) = self.press_at(pointer, waves, x, t_at) {
                self.commit(point, events);
            } else if let Some(which) = self.count_at(pointer, waves, x) {
                if response.double_clicked() || response.triple_clicked() {
                    events.push(Event::Count(which));
                }
            } else {
                let marks = Marks {
                    insertion: Some(t),
                    section: None,
                    ..self.marks
                };
                events.push(Event::Marks(marks));
                events.push(Event::Seek(t));
            }
        }
        if response.has_focus() && !super::controls::keys_elsewhere(ui.ctx()) {
            let pressed = |key: Key, mods: Modifiers| ui.input_mut(|i| i.consume_key(mods, key));
            let here_start = self
                .marks
                .section
                .map(|s| s.0.min(s.1))
                .or(self.marks.insertion);
            let here_end = self
                .marks
                .section
                .map(|s| s.0.max(s.1))
                .or(self.marks.insertion);
            if pressed(Key::I, Modifiers::SHIFT)
                && let Some(t) = here_start
            {
                self.commit(Drag::Start(t), events);
            }
            if pressed(Key::O, Modifiers::SHIFT)
                && let Some(t) = here_end
            {
                self.commit(Drag::End(t), events);
            }
            if pressed(Key::M, Modifiers::NONE) {
                events.extend(self.new_slice());
            }
            if (pressed(Key::Delete, Modifiers::NONE) || pressed(Key::Backspace, Modifiers::NONE))
                && drag.is_none()
            {
                events.extend(self.remove_point());
            }
        }
    }

    /// The chosen fade point's side and place among its side's points, while it is drawn.
    fn chosen_point(&self) -> Option<(bool, usize)> {
        let (rising, t) = self.marks.point?;
        let (from, fade_in, fade_out, to) = self.fade_ends()?;
        let length = if rising {
            fade_in - from
        } else {
            to - fade_out
        };
        if length <= 0.0 {
            return None;
        }
        let shape = self.shape()?;
        let side = if rising {
            &shape.rising
        } else {
            &shape.falling
        };
        let index = side.points.iter().position(|p| (p.t - t).abs() < 1e-9)?;
        Some((rising, index))
    }

    /// Delete with a fade point chosen: the point goes.
    fn remove_point(&self) -> Vec<Event> {
        let Some((rising, index)) = self.chosen_point() else {
            return Vec::new();
        };
        let Some(shape) = self.shape() else {
            return Vec::new();
        };
        let mut points = if rising { shape.rising } else { shape.falling }.points;
        points.remove(index);
        vec![
            Event::Marks(Marks {
                point: None,
                ..self.marks
            }),
            Event::Change(Change::FadePoints { rising, points }),
        ]
    }

    /// The marker of the slice at `t`, `None` for the last slice.
    /// Each slice's start and end, and the marker that ends it (`None` for the last); none
    /// without markers, as there are no counts to show.
    fn slices(&self) -> Vec<(f64, f64, Option<f64>)> {
        let seen = self.seen;
        let Some(end) = seen.end_or(self.file) else {
            return Vec::new();
        };
        if seen.slices.is_empty() {
            return Vec::new();
        }
        let mut from = seen.start;
        let mut out: Vec<_> = seen
            .slices
            .iter()
            .map(|m| {
                let slice = (from, m.time, Some(m.time));
                from = m.time;
                slice
            })
            .collect();
        out.push((from, end, None));
        out
    }

    /// Where the count of the slice `which` names is drawn, centred over the part of the slice
    /// in view along the bottom of the waves.
    fn count_box(&self, waves: Rect, x: &dyn Fn(f64) -> f32, (from, to): (f64, f64)) -> Rect {
        let mid = (x(from).max(waves.left()) + x(to).min(waves.right())) / 2.0;
        Rect::from_center_size(
            pos2(mid, waves.bottom() - COUNT_BAND / 2.0),
            vec2(COUNT_WIDTH, COUNT_BAND),
        )
    }

    /// The slice whose drawn count is under `at`.
    fn count_at(&self, at: Pos2, waves: Rect, x: &dyn Fn(f64) -> f32) -> Option<Option<f64>> {
        self.slices()
            .into_iter()
            .find(|(from, to, _)| self.count_box(waves, x, (*from, *to)).contains(at))
            .map(|(.., which)| which)
    }

    /// Where the count of the slice ended by `which` is drawn in the picture drawn in `rect`.
    pub fn count_rect(&self, rect: Rect, which: Option<f64>) -> Option<Rect> {
        let (a, b) = self.view()?;
        let waves = Rect::from_min_max(pos2(rect.left(), rect.top() + RULER), rect.max);
        let x = |t: f64| rect.left() + ((t - a) / (b - a)) as f32 * rect.width();
        let (from, to, _) = self.slices().into_iter().find(|(.., w)| match (w, which) {
            (Some(t), Some(u)) => (t - u).abs() < 1e-9,
            (None, None) => true,
            _ => false,
        })?;
        Some(self.count_box(waves, &x, (from, to)))
    }

    /// A point of a hand-drawn fade under the pointer, or with `add` a new one on the fade's line
    /// there.
    fn point_at(&self, at: Pos2, waves: Rect, x: &dyn Fn(f64) -> f32, add: bool) -> Option<Drag> {
        let shape = self.shape().filter(|s| curve::has_points(s.rising.kind))?;
        let (from, fade_in, fade_out, to) = self.fade_ends()?;
        for (rising, side, left, right) in [
            (true, &shape.rising, from, fade_in),
            (false, &shape.falling, fade_out, to),
        ] {
            if right - left <= 0.0 {
                continue;
            }
            let area = waves.shrink2(vec2(0.0, FADE_INSET));
            let place = |p: &CurvePoint| {
                pos2(
                    x(left + p.t * (right - left)),
                    area.bottom() - p.v as f32 * area.height(),
                )
            };
            if let Some(index) = side
                .points
                .iter()
                .position(|p| place(p).distance(at) <= GRAB + 1.0)
            {
                return Some(Drag::Point {
                    rising,
                    points: side.points.clone(),
                    index,
                });
            }
            if !add {
                continue;
            }
            let t = (f64::from(at.x - x(left)) / f64::from(x(right) - x(left))).clamp(0.0, 1.0);
            let drawn = curve::eval(side, rising).drawn(rising, t);
            let y = area.bottom() - drawn as f32 * area.height();
            // Clear of its ends, where the trims are.
            let inside = at.x > x(left) + GRAB && at.x < x(right) - GRAB;
            if inside && (y - at.y).abs() <= GRAB + 2.0 {
                // One that finds no room for a point is still the fade's, and takes none.
                let (points, index) = curve::adding(CurvePoint { t, v: drawn }, &side.points)
                    .unwrap_or_else(|| (side.points.clone(), usize::MAX));
                return Some(Drag::Point {
                    rising,
                    points,
                    index,
                });
            }
        }
        None
    }

    /// What the New Slice button and M make: a marker at the position line, or one on each
    /// edge of the section.
    pub fn new_slice(&self) -> Option<Event> {
        let wanted = match (self.marks.section, self.marks.insertion) {
            (Some((a, b)), _) => vec![a.min(b), a.max(b)],
            (None, Some(t)) => vec![t],
            (None, None) => return None,
        };
        Some(match self.seen.new_slices(&wanted, self.file) {
            Ok(times) => Event::Change(Change::AddSlices(times)),
            Err(why) => Event::Refused(why),
        })
    }

    fn commit(&self, done: Drag, events: &mut Vec<Event>) {
        let seen = self.seen;
        let change = match done {
            Drag::Start(t) if t == seen.start => return,
            Drag::Start(t) => match seen.start_refusal(t, self.file) {
                Some(why) => return events.push(Event::Refused(why)),
                None => Change::Start(t),
            },
            Drag::End(t) => match seen.end_refusal(t) {
                Some(why) => return events.push(Event::Refused(why)),
                None => {
                    let to = Seen::end_value(t, self.file);
                    if to == seen.end {
                        return;
                    }
                    Change::End(to)
                }
            },
            Drag::Slice {
                from, out: true, ..
            } => Change::RemoveSlice(from),
            Drag::Slice { from, to, .. } if from == to => return,
            Drag::Slice { from, to, .. } => Change::MoveSlice { from, to },
            Drag::FadeIn(t) | Drag::FadeOut(t) => {
                let Some((from, _, _, to)) = self.fade_ends() else {
                    return;
                };
                let span = (to - from).max(0.0);
                let (fade_in, fade_out) = (seen.fade_in.duration, seen.fade_out.duration);
                // Each fade gets at most the room the other leaves, and none when the stored
                // fades already overrun what plays (an end trimmed short of them).
                let (fade_in, fade_out) = if matches!(done, Drag::FadeIn(_)) {
                    (round_ms((t - from).min(span - fade_out).max(0.0)), fade_out)
                } else {
                    (fade_in, round_ms((to - t).min(span - fade_in).max(0.0)))
                };
                Change::Fades {
                    fade_in: Some(fade_in),
                    fade_out: Some(fade_out),
                    curve: None,
                }
            }
            Drag::Point {
                rising,
                points,
                index,
            } => {
                // The point keeps being chosen where it was let go.
                events.push(Event::Marks(Marks {
                    point: points.get(index).map(|p| (rising, p.t)),
                    ..self.marks
                }));
                let shape = self.shape();
                let stored = shape
                    .as_ref()
                    .map(|s| if rising { &s.rising } else { &s.falling });
                if stored.is_some_and(|side| side.points == points) {
                    return;
                }
                Change::FadePoints { rising, points }
            }
            Drag::Section(a, b) => {
                let marks = if (a - b).abs() < MIN_LENGTH / 2.0 {
                    Marks {
                        insertion: Some(a),
                        section: None,
                        ..self.marks
                    }
                } else {
                    Marks {
                        insertion: None,
                        section: Some((a.min(b), a.max(b))),
                        ..self.marks
                    }
                };
                return events.push(Event::Marks(marks));
            }
        };
        events.push(Event::Change(change));
    }

    fn zoom_and_pan(
        &self,
        ui: &Ui,
        response: &Response,
        t_at: &dyn Fn(f32) -> f64,
        events: &mut Vec<Event>,
    ) {
        if !response.hovered() {
            return;
        }
        let (scroll, zoom, pointer) =
            ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
        let Some((a, b)) = self.view() else {
            return;
        };
        if zoom != 1.0 {
            // Ctrl and the wheel, or a pinch: about the pointer.
            let anchor = pointer.map_or(0.5, |p| ((t_at(p.x) - a) / (b - a)).clamp(0.0, 1.0));
            if let Some(view) = self.zoomed(1.0 / f64::from(zoom), anchor) {
                events.push(Event::Marks(Marks {
                    view: Some(view),
                    ..self.marks
                }));
            }
        } else if scroll.x != 0.0 {
            let whole = self.file.unwrap_or(b);
            // The stretch follows the fingers: a sweep the picture's width moves it its length.
            let width = f64::from(response.rect.width().max(1.0));
            let shift = -f64::from(scroll.x) / width * (b - a);
            let start = (a + shift).clamp(0.0, (whole - (b - a)).max(0.0));
            events.push(Event::Marks(Marks {
                view: Some((start, start + (b - a))),
                ..self.marks
            }));
        }
    }

    fn paint(&self, ui: &Ui, rect: Rect, waves: Rect, (a, b): (f64, f64), drag: Option<&Drag>) {
        // Narrower than a point there is nothing to see, and the handles' edges would cross.
        if too_narrow(rect) {
            return;
        }
        let painter = ui.painter_at(rect);
        let x = |t: f64| rect.left() + ((t - a) / (b - a)) as f32 * rect.width();
        let colours = Colours::of(self.dark);
        painter.rect_filled(waves, 0, WAVE_GROUND);
        let ruler = Rect::from_min_max(rect.min, pos2(rect.right(), waves.top()));
        painter.rect_filled(ruler, 0, colours.ruler);
        if let Some(peaks) = self.peaks {
            paint_peaks(&painter, waves, peaks, &x, colours.wave);
        }
        let seen = self.seen;
        let start = match drag {
            Some(Drag::Start(t)) => *t,
            _ => seen.start,
        };
        let end = match drag {
            Some(Drag::End(t)) => Some(*t),
            _ => seen.end_or(self.file),
        };
        self.paint_ruler(ui, &painter, rect, ruler, (a, b), (start, end));
        // What the trims leave out is dimmed.
        let dim = Color32::from_black_alpha(140);
        painter.rect_filled(
            Rect::from_x_y_ranges(waves.left()..=x(start), waves.y_range()),
            0,
            dim,
        );
        if let Some(end) = end {
            painter.rect_filled(
                Rect::from_x_y_ranges(x(end)..=waves.right(), waves.y_range()),
                0,
                dim,
            );
        }
        // A skipped slice is darker than the slices that play, less so than what is trimmed off.
        if !seen.slices.is_empty() {
            let mut from = start;
            let counts = seen
                .slices
                .iter()
                .map(|m| (m.time, m.play_count))
                .chain(end.map(|e| (e, seen.last)));
            for (to, count) in counts {
                if count == PlayCount::Skip && to > from {
                    painter.rect_filled(
                        Rect::from_x_y_ranges(x(from)..=x(to), waves.y_range()),
                        0,
                        Color32::from_black_alpha(102),
                    );
                }
                from = to;
            }
        }
        if let Some((s, e)) = self.marks.section.or(match drag {
            Some(Drag::Section(s, e)) => Some((s.min(*e), s.max(*e))),
            _ => None,
        }) {
            // A light wash across the waves with faint edges, under the brighter position line.
            let (l, r) = (x(s), x(e));
            painter.rect_filled(
                Rect::from_x_y_ranges(l..=r.max(l + 1.0), waves.y_range()),
                0,
                YELLOW.gamma_multiply(0.22),
            );
            for edge in [l, r] {
                painter.vline(
                    edge,
                    waves.y_range(),
                    Stroke::new(1.0, YELLOW.gamma_multiply(0.35)),
                );
            }
        }
        if let Some(t) = self.marks.insertion {
            painter.vline(x(t), waves.y_range(), Stroke::new(1.0, YELLOW));
        }
        for (t, left) in [(Some(start), true), (end, false)] {
            let Some(t) = t else { continue };
            // One scrolled out of view is not drawn; one at the very edge is drawn whole.
            let px = x(t);
            if px < rect.left() - 1.0 || px > rect.right() + 1.0 {
                continue;
            }
            let px = px.clamp(rect.left() + 0.5, rect.right() - 0.5);
            painter.vline(px, waves.y_range(), Stroke::new(1.0, colours.trim));
            let tip = if left { px + HANDLE } else { px - HANDLE };
            painter.add(Shape::convex_polygon(
                vec![
                    pos2(px, waves.top()),
                    pos2(px, ruler.top() + 2.0),
                    pos2(tip, ruler.top() + 2.0),
                ],
                colours.trim,
                Stroke::NONE,
            ));
        }
        // Each marker as a green line with a handle in the ruler, each slice's count along the
        // bottom.
        if !seen.slices.is_empty() {
            let mut left = start;
            for m in &seen.slices {
                let (time, gone) = match drag {
                    Some(Drag::Slice { from, to, out }) if (from - m.time).abs() < 1e-9 => {
                        (*to, *out)
                    }
                    _ => (m.time, false),
                };
                if !gone {
                    let px = x(time);
                    painter.vline(px, waves.y_range(), Stroke::new(1.0, colours.marker));
                    painter.rect_filled(
                        Rect::from_min_size(pos2(px - 3.0, waves.top() - 8.0), vec2(6.0, 8.0)),
                        0,
                        colours.marker,
                    );
                }
                count_label(
                    &painter,
                    rect,
                    waves,
                    x(left),
                    x(time),
                    m.play_count,
                    colours.marker,
                );
                left = time;
            }
            if let Some(end) = end {
                count_label(
                    &painter,
                    rect,
                    waves,
                    x(left),
                    x(end),
                    seen.last,
                    colours.marker,
                );
            }
        }
        self.paint_fades(&painter, waves, &x, drag);
        if let Some(t) = self.position {
            painter.vline(x(t), waves.y_range(), Stroke::new(1.0, YELLOW));
        }
    }

    /// The ruler's ticks at a step that leaves room for a label, the labels beside them: one
    /// under the start handle's flag starts after it, one under the end handle's is left out, as
    /// is one that would run past the edge.
    fn paint_ruler(
        &self,
        ui: &Ui,
        painter: &egui::Painter,
        rect: Rect,
        ruler: Rect,
        (a, b): (f64, f64),
        (start, end): (f64, Option<f64>),
    ) {
        if self.file.is_none() || b <= a || too_narrow(rect) {
            return;
        }
        let x = |t: f64| rect.left() + ((t - a) / (b - a)) as f32 * rect.width();
        let colours = Colours::of(self.dark);
        let font = FontId::monospace(9.0);
        let min_step = (b - a) * 70.0 / f64::from(rect.width());
        let step = STEPS.into_iter().find(|s| *s >= min_step).unwrap_or(3600.0);
        let start_edge = x(start).clamp(rect.left() + 0.5, rect.right() - 0.5);
        let end_edge = end.map(|e| x(e).clamp(rect.left() + 0.5, rect.right() - 0.5));
        let mut t = (a / step).ceil() * step;
        while t <= b {
            let px = x(t);
            painter.rect_filled(
                Rect::from_min_size(pos2(px, ruler.bottom() - 6.0), vec2(1.0, 6.0)),
                0,
                colours.tick,
            );
            let text = crate::times::running(t);
            let galley = ui.fonts_mut(|f| f.layout_no_wrap(text, font.clone(), colours.label));
            let width = galley.size().x;
            let mut at = Some(px + 2.0);
            let clear = start_edge + HANDLE + 2.0;
            if let Some(l) = at
                && l < clear
                && l + width > start_edge
            {
                at = Some(clear);
            }
            if let (Some(l), Some(edge)) = (at, end_edge)
                && l + width > edge - HANDLE
                && l < edge
            {
                at = None;
            }
            if at.is_some_and(|l| l + width > rect.right()) {
                at = None;
            }
            if let Some(l) = at {
                painter.galley(pos2(l, ruler.top() + 2.0), galley, colours.label);
            }
            t += step;
        }
    }

    fn paint_fades(
        &self,
        painter: &egui::Painter,
        waves: Rect,
        x: &dyn Fn(f64) -> f32,
        drag: Option<&Drag>,
    ) {
        let Some((from, mut fade_in, mut fade_out, to)) = self.fade_ends() else {
            return;
        };
        match drag {
            // Drawn as it will be let go: with no room the fade-in shrinks to its start and the
            // fade-out to its end.
            Some(Drag::FadeIn(t)) => fade_in = t.min(fade_out).max(from),
            Some(Drag::FadeOut(t)) => fade_out = t.max(fade_in).min(to),
            _ => {}
        }
        let mut shape = self.shape().map_or_else(
            || {
                let curve = FadeCueCurve::like(self.seen.fade_in.curve);
                (
                    curve.rising,
                    FadeCueCurve::like(self.seen.fade_out.curve).falling,
                )
            },
            |s| (s.rising, s.falling),
        );
        let chosen = match drag {
            Some(Drag::Point {
                rising,
                points,
                index,
            }) => {
                let side = if *rising { &mut shape.0 } else { &mut shape.1 };
                side.points.clone_from(points);
                Some((*rising, *index))
            }
            _ => self.chosen_point(),
        };
        let yellow = YELLOW;
        let area = waves.shrink2(vec2(0.0, FADE_INSET));
        let at = |t: f64, v: f64| pos2(x(t), area.bottom() - v as f32 * area.height());
        // Full level between the fades.
        if fade_out >= fade_in {
            painter.line_segment(
                [at(fade_in, 1.0), at(fade_out, 1.0)],
                Stroke::new(1.5, yellow),
            );
        }
        for (rising, side, left, right) in [
            (true, &shape.0, from, fade_in),
            (false, &shape.1, fade_out, to),
        ] {
            let handle = if rising { right } else { left };
            painter.rect_filled(
                Rect::from_center_size(pos2(x(handle), waves.top() + FADE_INSET), vec2(6.0, 6.0)),
                0,
                yellow,
            );
            if right - left <= 0.0 {
                continue;
            }
            let eval = curve::eval(side, rising);
            let steps = ((x(right) - x(left)).abs() as usize).clamp(2, 400);
            let line: Vec<Pos2> = (0..=steps)
                .map(|i| {
                    let u = i as f64 / steps as f64;
                    at(left + u * (right - left), eval.drawn(rising, u))
                })
                .collect();
            // A custom shape's guide: straight from point to point, which the curve passes near.
            if side.kind == CurveType::Custom {
                let (first, last) = if rising { (0.0, 1.0) } else { (1.0, 0.0) };
                let knots: Vec<Pos2> = std::iter::once(at(left, first))
                    .chain(
                        side.points
                            .iter()
                            .map(|p| at(left + p.t * (right - left), p.v)),
                    )
                    .chain(std::iter::once(at(right, last)))
                    .collect();
                painter.extend(Shape::dashed_line(
                    &knots,
                    Stroke::new(1.0, curve::GUIDE),
                    3.0,
                    3.0,
                ));
            }
            painter.add(Shape::line(line, Stroke::new(1.5, yellow)));
            if curve::has_points(side.kind) {
                for (i, p) in side.points.iter().enumerate() {
                    let centre = at(left + p.t * (right - left), p.v);
                    // The chosen one larger and ringed, as on the Fade cue's curve.
                    if chosen == Some((rising, i)) {
                        painter.circle_filled(centre, 4.5, yellow);
                        painter.circle_stroke(centre, 4.5, Stroke::new(1.0, Color32::WHITE));
                    } else {
                        painter.circle_filled(centre, 3.5, yellow);
                    }
                }
            }
        }
    }
}

/// The waves' ground, the same in either appearance.
const WAVE_GROUND: Color32 = Color32::from_rgb(4, 6, 34);
/// The position line, the section and the fades.
const YELLOW: Color32 = Color32::from_rgb(255, 214, 10);
/// The ruler's steps, the least of them that leaves a label room.
const STEPS: [f64; 17] = [
    0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0,
    3600.0,
];

/// The picture's colours in an appearance, as the macOS app's system colours draw.
struct Colours {
    ruler: Color32,
    tick: Color32,
    label: Color32,
    wave: Color32,
    trim: Color32,
    marker: Color32,
}

impl Colours {
    fn of(dark: bool) -> Self {
        if dark {
            Self {
                ruler: Color32::from_gray(30),
                tick: Color32::from_gray(154),
                label: Color32::from_gray(152),
                wave: Color32::from_rgb(0, 210, 224),
                trim: Color32::from_rgb(255, 146, 48),
                marker: Color32::from_rgb(48, 209, 88),
            }
        } else {
            Self {
                ruler: Color32::WHITE,
                tick: Color32::from_gray(128),
                label: Color32::from_gray(128),
                wave: Color32::from_rgb(0, 195, 208),
                trim: Color32::from_rgb(255, 141, 40),
                marker: Color32::from_rgb(40, 199, 80),
            }
        }
    }
}

/// A slice's count, centred over the slice along the bottom of the waves.
fn count_label(
    painter: &egui::Painter,
    rect: Rect,
    waves: Rect,
    left: f32,
    right: f32,
    count: PlayCount,
    colour: Color32,
) {
    let mid = (left.max(rect.left()) + right.min(rect.right())) / 2.0;
    painter.text(
        pos2(mid, waves.bottom() - COUNT_BAND / 2.0),
        Align2::CENTER_CENTER,
        count_text(count),
        FontId::monospace(10.0),
        colour,
    );
}

/// The file's channels as one waveform: each column's lowest and highest peak over every channel.
fn paint_peaks(
    painter: &egui::Painter,
    waves: Rect,
    peaks: &WaveformData,
    x: &dyn Fn(f64) -> f32,
    colour: Color32,
) {
    let n = peaks
        .channels
        .iter()
        .map(|c| c.min.len().min(c.max.len()))
        .min()
        .unwrap_or(0);
    if n == 0 || peaks.end <= peaks.start {
        return;
    }
    let mid = waves.center().y;
    let half = waves.height() / 2.0 * 0.95;
    let width = (peaks.end - peaks.start) / n as f64;
    let full = f32::from(WAVEFORM_PEAK_SCALE);
    let draw = |(px, lo, hi): (i32, i16, i16)| {
        let top = mid - f32::from(hi) / full * half;
        let bottom = (mid - f32::from(lo) / full * half).max(top + 1.0);
        painter.vline(px as f32 + 0.5, top..=bottom, Stroke::new(1.0, colour));
    };
    let mut column: Option<(i32, i16, i16)> = None;
    for i in 0..n {
        let px = x(peaks.start + width * (i as f64 + 0.5)).floor();
        if px < waves.left() - 1.0 || px > waves.right() + 1.0 {
            continue;
        }
        let mut lo = i16::MAX;
        let mut hi = i16::MIN;
        for c in &peaks.channels {
            if let (Some(l), Some(h)) = (c.min.get(i), c.max.get(i)) {
                lo = lo.min(*l);
                hi = hi.max(*h);
            }
        }
        let px = px as i32;
        column = match column {
            Some((at, l, h)) if at == px => Some((at, l.min(lo), h.max(hi))),
            Some(done) => {
                draw(done);
                Some((px, lo, hi))
            }
            None => Some((px, lo, hi)),
        };
    }
    if let Some(done) = column {
        draw(done);
    }
}

/// Under a point wide (or of no width at all) nothing is drawn.
fn too_narrow(rect: Rect) -> bool {
    rect.width().is_nan() || rect.width() < 1.0
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A waveform squeezed under a point wide (a narrow inspector) draws nothing and does not
    /// panic: the trim handles' edges would cross.
    #[test]
    fn a_waveform_under_a_point_wide_draws_nothing() {
        let workspace = openlab_core::Workspace::new_empty(
            openlab_core::WorkspaceId(uuid::Uuid::from_u128(1)),
            openlab_core::CueListId(uuid::Uuid::from_u128(2)),
            openlab_core::PatchId(uuid::Uuid::from_u128(3)),
            openlab_core::NetworkPatchId(uuid::Uuid::from_u128(4)),
        );
        let cue = crate::cues::new_cue("audio", &workspace, None).unwrap();
        let mut seen = crate::slices::seen(&cue.kind).unwrap();
        seen.end = Some(8.0);
        let wave = Wave {
            id: Id::unique("narrow"),
            seen: &seen,
            file: Some(10.0),
            peaks: None,
            marks: Marks::default(),
            position: Some(1.0),
            editable: true,
            dark: false,
            empty: "",
        };
        let ctx = egui::Context::default();
        let mut done = ctx.run_ui(egui::RawInput::default(), |ui| {
            for width in [0.5, 0.0] {
                let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(width, 80.0));
                let _ = wave.show(ui, rect);
            }
        });
        done.textures_delta.clear();
    }
}
