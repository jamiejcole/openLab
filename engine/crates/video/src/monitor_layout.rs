// SPDX-License-Identifier: GPL-3.0-or-later

//! The parts of a monitor window's remembered place that need no window: fitting a frame onto
//! the screens connected now, and holding back the reports of a window being dragged.

use std::time::{Duration, Instant};

use openlab_core::stage_link::{MONITOR_REPORT_MS, MonitorLayout};

/// A frame as the system gives it: x, y (the bottom left corner, y up), width, height.
pub type Frame = [i32; 4];

/// How far each further window of a stage opens from the one it copies, in points.
pub const CLONE_STEP: i32 = 24;
/// The least a monitor window may be made, in points, when its remembered frame is fitted.
pub const LEAST_SIDE: i32 = 90;

fn area([x, y, w, h]: Frame, [sx, sy, sw, sh]: Frame) -> i64 {
    let across = (x.saturating_add(w).min(sx.saturating_add(sw)) as i64) - (x.max(sx) as i64);
    let up = (y.saturating_add(h).min(sy.saturating_add(sh)) as i64) - (y.max(sy) as i64);
    if across > 0 && up > 0 { across * up } else { 0 }
}

/// `frame` kept where it is when it lies wholly on one of `screens` (the usable area of each
/// connected display, the main one first); else moved, and made smaller if it must be, onto the
/// screen it overlaps most (the main one when it overlaps none), so a window remembered on a
/// display that is gone, or half off one, opens where it can be seen and reached. With no
/// screens known the frame is kept.
pub fn fit_frame(frame: Frame, screens: &[Frame]) -> Frame {
    let [x, y, w, h] = frame;
    let (w, h) = (w.max(LEAST_SIDE), h.max(LEAST_SIDE));
    let whole = [x, y, w, h];
    let Some(&first) = screens.first() else {
        return whole;
    };
    let on = |s: &Frame| {
        x >= s[0]
            && y >= s[1]
            && i64::from(x) + i64::from(w) <= i64::from(s[0]) + i64::from(s[2])
            && i64::from(y) + i64::from(h) <= i64::from(s[1]) + i64::from(s[3])
    };
    if screens.iter().any(on) {
        return whole;
    }
    // The first of equals wins, so the main display is the fallback.
    let mut best = first;
    let mut most = area(whole, first);
    for s in &screens[1..] {
        let a = area(whole, *s);
        if a > most {
            (best, most) = (*s, a);
        }
    }
    let [sx, sy, sw, sh] = best;
    let w = w.min(sw.max(1));
    let h = h.min(sh.max(1));
    let x = x.clamp(sx, sx.saturating_add(sw - w).max(sx));
    let y = y.clamp(sy, sy.saturating_add(sh - h).max(sy));
    [x, y, w, h]
}

/// What the stage host last told the engine of a stage's monitor windows, and what it has not
/// yet: a window being dragged changes its frame on every pixel, so a change is reported once
/// it has stood for [`MONITOR_REPORT_MS`] since the last report (or at once when the window
/// goes).
#[derive(Debug, Default)]
pub struct Report {
    /// What the engine has (or the first the windows showed: a window opened as it was
    /// remembered tells nothing new).
    told: Option<MonitorLayout>,
    pending: Option<MonitorLayout>,
    at: Option<Instant>,
}

impl Report {
    /// A report of a stage that opens at `told`.
    pub fn new(told: Option<MonitorLayout>) -> Self {
        Self {
            told,
            pending: None,
            at: None,
        }
    }

    /// A window is now as `layout`.
    pub fn seen(&mut self, layout: MonitorLayout) {
        if self.told.is_none() {
            // The first sight of a window with nothing remembered is where it was put, not a
            // move.
            self.told = Some(layout);
        } else if self.told == Some(layout) {
            self.pending = None;
        } else {
            self.pending = Some(layout);
        }
    }

    /// The layout to report now: a change seen, and the last report at least
    /// [`MONITOR_REPORT_MS`] ago or `force`d (a window is closing).
    pub fn due(&mut self, now: Instant, force: bool) -> Option<MonitorLayout> {
        let layout = self.pending?;
        let wait = Duration::from_millis(MONITOR_REPORT_MS);
        if !force
            && self
                .at
                .is_some_and(|t| now.saturating_duration_since(t) < wait)
        {
            return None;
        }
        self.pending = None;
        self.told = Some(layout);
        self.at = Some(now);
        Some(layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Frame = [0, 0, 1440, 875];
    const RIGHT: Frame = [1440, -100, 1920, 1055];

    #[test]
    fn a_frame_on_a_connected_screen_is_kept() {
        let f = [100, 100, 640, 360];
        assert_eq!(fit_frame(f, &[MAIN, RIGHT]), f);
        let on_right = [1500, 0, 640, 360];
        assert_eq!(fit_frame(on_right, &[MAIN, RIGHT]), on_right);
        // Nothing known of the screens: kept as it was.
        assert_eq!(fit_frame(f, &[]), f);
    }

    #[test]
    fn a_frame_off_the_connected_screens_comes_back_whole_onto_one() {
        // Remembered on a display now unplugged, far to the right.
        let gone = [3000, 200, 640, 360];
        assert_eq!(fit_frame(gone, &[MAIN]), [800, 200, 640, 360]);
        // Half off the bottom and left of the screen it overlaps most.
        assert_eq!(fit_frame([-300, -200, 640, 360], &[MAIN]), [0, 0, 640, 360]);
        // Straddling two screens: moved onto the one it covers more of.
        assert_eq!(
            fit_frame([1300, 100, 640, 360], &[MAIN, RIGHT]),
            [1440, 100, 640, 360]
        );
        // Larger than the screen: made to fit it.
        assert_eq!(fit_frame([0, 0, 5000, 4000], &[MAIN]), [0, 0, 1440, 875]);
        // Nowhere near any: the main screen.
        assert_eq!(
            fit_frame([-90_000, 9_000_000, 640, 360], &[MAIN, RIGHT]),
            [0, 515, 640, 360]
        );
        // A sliver of a window is made usable.
        assert_eq!(fit_frame([10, 10, 3, 3], &[MAIN]), [10, 10, 90, 90]);
        // Extremes never overflow.
        let wild = fit_frame([i32::MAX, i32::MIN, i32::MAX, i32::MAX], &[MAIN]);
        assert!(wild[0] >= 0 && wild[0] + wild[2] <= 1440, "{wild:?}");
        assert!(wild[1] >= 0 && wild[1] + wild[3] <= 875, "{wild:?}");
    }

    fn layout(x: i32) -> MonitorLayout {
        MonitorLayout {
            float: false,
            x,
            y: 0,
            width: 100,
            height: 100,
        }
    }

    #[test]
    fn a_drag_is_reported_once_it_has_stood_and_a_closing_window_at_once() {
        let t0 = Instant::now();
        let mut r = Report::new(Some(layout(0)));
        // Unchanged: nothing to say.
        r.seen(layout(0));
        assert_eq!(r.due(t0, false), None);
        // The first change goes straight away; the ones of a drag after it wait.
        r.seen(layout(5));
        assert_eq!(r.due(t0, false), Some(layout(5)));
        r.seen(layout(9));
        r.seen(layout(12));
        assert_eq!(r.due(t0 + Duration::from_millis(100), false), None);
        assert_eq!(
            r.due(t0 + Duration::from_millis(MONITOR_REPORT_MS), false),
            Some(layout(12))
        );
        assert_eq!(r.due(t0 + Duration::from_secs(9), false), None);
        // Moved back to what the engine has: nothing owed.
        r.seen(layout(40));
        r.seen(layout(12));
        assert_eq!(r.due(t0 + Duration::from_secs(9), false), None);
        // A window going says its last place whatever the time.
        r.seen(layout(77));
        assert_eq!(r.due(t0 + Duration::from_secs(9), true), Some(layout(77)));
    }

    #[test]
    fn the_first_sight_of_a_new_window_is_not_a_move() {
        let t0 = Instant::now();
        let mut r = Report::new(None);
        r.seen(layout(3));
        assert_eq!(r.due(t0, true), None);
        r.seen(layout(4));
        assert_eq!(r.due(t0, true), Some(layout(4)));
    }
}
