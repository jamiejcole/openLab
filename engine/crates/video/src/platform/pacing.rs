// SPDX-License-Identifier: GPL-3.0-or-later

//! A display's refreshes as every platform paces pictures by them: what the thread that sees
//! each refresh tells the main thread, how that reads as the display's clock, and which of the
//! refreshes and the timer draw the frames.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::time::Duration;

use crate::host::Refresh;

/// How often playing pictures are drawn again when no display's refreshes draw them.
pub const FRAME_EVERY: Duration = Duration::from_millis(16);

/// How long without a frame asked by a display's refresh before the timer draws again while a
/// display drives the frames (its display asleep or gone: the picture plays on until its pace
/// is lost).
const REFRESH_GRACE: Duration = Duration::from_millis(50);

/// Whether a frame queued now (`by_refresh`: by a display's refresh, else by the timer) is
/// drawn: while a display's refreshes drive the frames (`driving`) and one asked for a frame
/// within [`REFRESH_GRACE`] (the last `since_refresh` ago), only theirs are, so the cadence is
/// the display's; otherwise the timer's.
pub fn frame_due(by_refresh: bool, driving: bool, since_refresh: Option<Duration>) -> bool {
    by_refresh || !driving || since_refresh.is_none_or(|t| t >= REFRESH_GRACE)
}

/// How long a started display link may take to report its first refresh before its display is
/// taken to give no refresh clock.
const FIRST_REFRESH_WITHIN: Duration = Duration::from_secs(1);

/// The furthest ahead a refresh a frame drawn now is shown at can be: Core Video says a refresh
/// or two; one said further ahead is no clock to draw by.
const MOST_LEAD: f64 = 1.0;

/// How many times a read torn by the callback's write is tried again before the last whole one
/// is used instead.
const READ_TRIES: u32 = 4;

/// What a display link's callback last saw, shared with the main thread through atomics only:
/// the refresh a frame drawn then is shown at, as its video time (seconds, the bits of an
/// `f64`; NaN when the time stamp gave none) and its host time (Core Video's host clock).
/// Written by the link's callback alone; `seq` is odd while it writes, so a read that sees it
/// change, or odd, was torn and is tried again.
pub struct Shared {
    seq: AtomicU64,
    time: AtomicU64,
    host: AtomicU64,
    /// The main thread wants a frame at each refresh of this display.
    pub drive: AtomicBool,
    /// Asks the main thread for a frame; it never waits.
    pub wake: fn(),
}

impl Shared {
    pub fn new(wake: fn()) -> Self {
        Self {
            seq: AtomicU64::new(0),
            time: AtomicU64::new(f64::NAN.to_bits()),
            host: AtomicU64::new(0),
            drive: AtomicBool::new(false),
            wake,
        }
    }

    /// The callback's write of one refresh (one writer: a link calls back on one thread).
    pub fn publish(&self, time: f64, host: u64) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.time.store(time.to_bits(), Ordering::Relaxed);
        self.host.store(host, Ordering::Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// The last refresh written whole, or `None` when every try was torn by a write.
    pub fn load(&self) -> Option<(f64, u64)> {
        for _ in 0..READ_TRIES {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let time = f64::from_bits(self.time.load(Ordering::Relaxed));
            let host = self.host.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return Some((time, host));
            }
        }
        None
    }
}

/// A link's clock from its last refresh read (`last`: video time and host time), started at
/// host time `started`, with the host clock at `now` ticking `frequency` times a second, and
/// `waited` since it started. A refresh from before the start (a stopped link's) is not taken:
/// it may be long gone.
pub fn reading(
    last: Option<(f64, u64)>,
    started: u64,
    (now, frequency): (u64, f64),
    waited: Duration,
) -> Refresh {
    if let Some((time, host)) = last
        && time.is_finite()
        && host >= started
        && frequency > 0.0
    {
        let lead = (i128::from(host) - i128::from(now)) as f64 / frequency;
        if lead.is_finite() && lead <= MOST_LEAD {
            return Refresh::At { time, lead };
        }
    }
    if waited < FIRST_REFRESH_WITHIN {
        Refresh::Pending
    } else {
        Refresh::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// While a display's refreshes drive the frames, the timer draws none, so the cadence is
    /// the display's; once they stop asking (a display asleep or gone) the timer draws again
    /// within the grace, so the picture never freezes; with no driving display, the timer's.
    #[test]
    fn a_driving_displays_refreshes_draw_the_frames_and_the_timer_only_once_they_stop() {
        let ms = |ms| Some(Duration::from_millis(ms));
        assert!(frame_due(true, true, ms(0)));
        assert!(!frame_due(false, true, ms(16)));
        assert!(!frame_due(false, true, ms(49)));
        assert!(frame_due(false, true, ms(50)));
        assert!(frame_due(false, true, None));
        assert!(frame_due(false, false, ms(1)));
    }

    /// A refresh read since the link started is its clock, with how far ahead of now it is
    /// shown (behind: negative); one from before the start, more than a second ahead, or none,
    /// is pending for a second and then no clock.
    #[test]
    fn a_links_reading_is_its_refresh_and_how_far_ahead_it_is_shown() {
        let soon = Duration::from_millis(10);
        // A host clock of 1000 ticks a second.
        let clock = (5_000, 1000.0);
        assert_eq!(
            reading(Some((2.5, 5_016)), 4_000, clock, soon),
            Refresh::At {
                time: 2.5,
                lead: 0.016
            }
        );
        assert_eq!(
            reading(Some((2.5, 4_990)), 4_000, clock, soon),
            Refresh::At {
                time: 2.5,
                lead: -0.01
            }
        );
        let late = FIRST_REFRESH_WITHIN;
        let too_far = 5_000 + 1_001;
        for last in [
            None,
            Some((2.5, 3_999)),
            Some((f64::NAN, 5_016)),
            Some((2.5, too_far)),
        ] {
            assert_eq!(reading(last, 4_000, clock, soon), Refresh::Pending);
            assert_eq!(reading(last, 4_000, clock, late), Refresh::None);
        }
        assert_eq!(
            reading(Some((2.5, 5_016)), 4_000, (5_000, 0.0), late),
            Refresh::None
        );
    }

    /// A read never sees one refresh's video time with another's host time, however the
    /// callback's writes fall against it. The writer runs until the reader has seen enough
    /// whole reads, so a reader the system leaves waiting still gets its reads.
    #[test]
    fn a_refresh_is_read_whole_while_it_is_written() {
        let shared: &'static Shared = Box::leak(Box::new(Shared::new(|| {})));
        assert!(shared.load().is_some_and(|(t, _)| t.is_nan()));
        let stop: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
        let writer = std::thread::spawn(move || {
            let mut i = 0u64;
            while !stop.load(Ordering::Relaxed) {
                i += 1;
                shared.publish(i as f64, i);
            }
            i
        });
        let mut whole = 0;
        while whole < 10_000 {
            if let Some((time, host)) = shared.load()
                && time.is_finite()
            {
                assert_eq!(time as u64, host);
                whole += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        let last = writer.join().unwrap();
        assert_eq!(shared.load(), Some((last as f64, last)));
    }
}
