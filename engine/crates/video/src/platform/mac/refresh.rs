// SPDX-License-Identifier: GPL-3.0-or-later

//! Each display's own clock, for pictures on the video clock (QLab 5 manual p. 211): a Core
//! Video display link per display that paces a picture, read as the video time of the refresh
//! a frame drawn now is shown at, and how far ahead that refresh is. The video time moves on by
//! the display's nominal refresh period at every refresh, so a picture paced by it moves on one
//! refresh at a time however far the display's real rate is from the audio device's.
//!
//! The link of the display that drives the frames also wakes the main thread at each refresh
//! (`DisplayClocks::pace_by`), so its frames are drawn one a refresh. A link runs only while a
//! picture is paced by its display, and is let go when its display goes or changes.
//!
//! Core Video's display link is deprecated from macOS 15 for AppKit's, which needs macOS 14 and
//! calls back on the main thread; openLab runs from macOS 12, so it keeps Core Video's, whose
//! callback runs on a thread of its own and never waits for the main thread.
#![allow(deprecated)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::time::{Duration, Instant};

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGDirectDisplayID;
use objc2_core_video::{
    CVDisplayLink, CVGetCurrentHostTime, CVGetHostClockFrequency, CVOptionFlags, CVReturn,
    CVTimeStamp, CVTimeStampFlags, kCVReturnSuccess,
};

use crate::host::Refresh;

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
struct Shared {
    seq: AtomicU64,
    time: AtomicU64,
    host: AtomicU64,
    /// The main thread wants a frame at each refresh of this display.
    drive: AtomicBool,
    /// Asks the main thread for a frame; it never waits.
    wake: fn(),
}

impl Shared {
    fn new(wake: fn()) -> Self {
        Self {
            seq: AtomicU64::new(0),
            time: AtomicU64::new(f64::NAN.to_bits()),
            host: AtomicU64::new(0),
            drive: AtomicBool::new(false),
            wake,
        }
    }

    /// The callback's write of one refresh (one writer: a link calls back on one thread).
    fn publish(&self, time: f64, host: u64) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.time.store(time.to_bits(), Ordering::Relaxed);
        self.host.store(host, Ordering::Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// The last refresh written whole, or `None` when every try was torn by a write.
    fn load(&self) -> Option<(f64, u64)> {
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

/// One display's link.
struct Link {
    link: CFRetained<CVDisplayLink>,
    /// Shared with the link's callback on Core Video's thread; never freed (see `make_link`).
    shared: &'static Shared,
    /// When it was last started, by this process's clock and by the host clock; `None` while
    /// stopped.
    started: Option<(Instant, u64)>,
    /// The last refresh read whole: a read torn by the callback's write gives this.
    last: Option<(f64, u64)>,
}

impl Link {
    fn start(&mut self) {
        if self.link.start() == kCVReturnSuccess {
            self.started = Some((Instant::now(), CVGetCurrentHostTime()));
        }
    }

    fn stop(&mut self) {
        self.shared.drive.store(false, Ordering::Release);
        if self.started.take().is_some() {
            self.link.stop();
        }
    }
}

/// The display links made so far, by display id; `None`: the display has none (it was asked
/// and refused).
pub struct DisplayClocks {
    links: HashMap<String, Option<Link>>,
    /// What a driving link calls at each refresh.
    wake: fn(),
}

impl Default for DisplayClocks {
    /// Links that wake nothing.
    fn default() -> Self {
        Self::waking(|| {})
    }
}

/// The display link's callback, on Core Video's thread at each refresh: it stores the refresh
/// a frame drawn now is shown at for `read`, and asks for that frame when its display drives
/// the frames. Atomics, and a wake that never waits; it cannot panic.
unsafe extern "C-unwind" fn on_refresh(
    _link: NonNull<CVDisplayLink>,
    _now: NonNull<CVTimeStamp>,
    output: NonNull<CVTimeStamp>,
    _flags: CVOptionFlags,
    _flags_out: NonNull<CVOptionFlags>,
    user: *mut c_void,
) -> CVReturn {
    // SAFETY: Core Video passes a valid time stamp for the call, and `user` is the `Shared`
    // that `make_link` leaked for this link, alive for the rest of the process.
    let (output, shared) = unsafe { (output.as_ref(), &*user.cast::<Shared>()) };
    let time = video_time(output).unwrap_or(f64::NAN);
    shared.publish(time, output.hostTime);
    if shared.drive.load(Ordering::Acquire) {
        (shared.wake)();
    }
    kCVReturnSuccess
}

impl DisplayClocks {
    /// Links whose driving one calls `wake` at each refresh.
    pub fn waking(wake: fn()) -> Self {
        Self {
            links: HashMap::new(),
            wake,
        }
    }

    /// Display `id`'s (CoreGraphics `cg`) clock now, starting its link if it is stopped: the
    /// video time of the refresh a frame drawn now is shown at, and how far ahead that is;
    /// [`Refresh::Pending`] while a started link has yet to report a refresh;
    /// [`Refresh::None`] when it has no link or the link gives no video time.
    pub fn read(&mut self, id: &str, cg: CGDirectDisplayID) -> Refresh {
        // Looked up first: this runs on every frame, and a new key is a new string.
        if !self.links.contains_key(id) {
            self.links.insert(id.to_owned(), make_link(cg, self.wake));
        }
        let Some(Some(link)) = self.links.get_mut(id) else {
            return Refresh::None;
        };
        if link.started.is_none() {
            link.start();
        }
        let Some((started, started_host)) = link.started else {
            return Refresh::None;
        };
        if let Some(seen) = link.shared.load() {
            link.last = Some(seen);
        }
        reading(
            link.last,
            started_host,
            (CVGetCurrentHostTime(), CVGetHostClockFrequency()),
            started.elapsed(),
        )
    }

    /// Only the links of `displays` (the displays pictures are paced by now) run; with
    /// `drives`, the first's wakes the main thread at each of its refreshes. Every other link
    /// stops.
    pub fn pace_by(&mut self, displays: &[&str], drives: bool) {
        for (id, link) in &mut self.links {
            let Some(link) = link else { continue };
            match displays.iter().position(|d| d == id) {
                Some(i) => link.shared.drive.store(drives && i == 0, Ordering::Release),
                None => link.stop(),
            }
        }
    }

    /// Whether a running link wakes the main thread at its refreshes.
    pub fn driving(&self) -> bool {
        (self.links.values().flatten())
            .any(|l| l.started.is_some() && l.shared.drive.load(Ordering::Acquire))
    }

    /// Lets go of the links of displays not in `ids` (unplugged, or changed: a new link is made
    /// for one when it is next read).
    pub fn keep(&mut self, ids: &[&str]) {
        self.links.retain(|id, link| {
            let kept = ids.contains(&id.as_str());
            if let (false, Some(l)) = (kept, link) {
                l.stop();
            }
            kept
        });
    }
}

impl Drop for DisplayClocks {
    fn drop(&mut self) {
        for l in self.links.values_mut().flatten() {
            l.stop();
        }
    }
}

/// A stopped display link for display `cg` whose driving refreshes call `wake`, if it has one.
/// Its callback's `Shared` is leaked: Core Video may still be running the callback as the link
/// is stopped and released, so it is never freed (a few dozen bytes for each display a link is
/// made for: a link is made again only after its display went or changed).
fn make_link(cg: CGDirectDisplayID, wake: fn()) -> Option<Link> {
    let mut raw: *mut CVDisplayLink = std::ptr::null_mut();
    // SAFETY: `raw` is a valid out pointer; a link made is returned with a +1 reference.
    let made = unsafe { CVDisplayLink::create_with_cg_display(cg, NonNull::from(&mut raw)) };
    if made != kCVReturnSuccess {
        return None;
    }
    // SAFETY: a successful create returns a link owned by the caller (the Create rule).
    let link = unsafe { CFRetained::from_raw(NonNull::new(raw)?) };
    let shared: &'static Shared = Box::leak(Box::new(Shared::new(wake)));
    let user = std::ptr::from_ref(shared).cast_mut().cast::<c_void>();
    // SAFETY: `on_refresh` only reads its time stamp and uses `user`, a `Shared` that lives
    // for the rest of the process.
    let set = unsafe { link.set_output_callback(Some(on_refresh), user) };
    (set == kCVReturnSuccess).then_some(Link {
        link,
        shared,
        started: None,
        last: None,
    })
}

/// The video time (seconds) of the refresh `stamp` is for, if it gives one with its host time.
fn video_time(stamp: &CVTimeStamp) -> Option<f64> {
    let wanted = CVTimeStampFlags::VideoTimeValid.0
        | CVTimeStampFlags::VideoRefreshPeriodValid.0
        | CVTimeStampFlags::HostTimeValid.0;
    if stamp.flags & wanted != wanted
        || stamp.videoTimeScale <= 0
        || stamp.videoRefreshPeriod <= 0
        || stamp.videoTime < 0
    {
        return None;
    }
    let refreshes = stamp.videoTime / stamp.videoRefreshPeriod;
    let t = refreshes as f64 * stamp.videoRefreshPeriod as f64 / f64::from(stamp.videoTimeScale);
    t.is_finite().then_some(t)
}

/// A link's clock from its last refresh read (`last`: video time and host time), started at
/// host time `started`, with the host clock at `now` ticking `frequency` times a second, and
/// `waited` since it started. A refresh from before the start (a stopped link's) is not taken:
/// it may be long gone.
fn reading(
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
    use objc2_core_video::CVSMPTETime;
    use std::sync::atomic::AtomicU32;

    /// A time stamp with these fields and every other one empty.
    fn stamp(flags: u64, scale: i32, time: i64, period: i64) -> CVTimeStamp {
        CVTimeStamp {
            version: 0,
            videoTimeScale: scale,
            videoTime: time,
            hostTime: 0,
            rateScalar: 0.0,
            videoRefreshPeriod: period,
            smpteTime: CVSMPTETime {
                subframes: 0,
                subframeDivisor: 0,
                counter: 0,
                r#type: 0,
                flags: 0,
                hours: 0,
                minutes: 0,
                seconds: 0,
                frames: 0,
            },
            flags,
            reserved: 0,
        }
    }

    /// The time is its refresh's, whatever part of a refresh the stamp is past it; a stamp
    /// with no valid video time, period or host time is no refresh clock.
    #[test]
    fn a_display_reads_as_the_time_of_its_refresh_or_none() {
        let ok = CVTimeStampFlags::VideoTimeValid.0
            | CVTimeStampFlags::VideoRefreshPeriodValid.0
            | CVTimeStampFlags::HostTimeValid.0;
        // 60 Hz in a 600 timescale: refreshes every 10 units; 125 units is 12 and a half.
        assert_eq!(video_time(&stamp(ok, 600, 125, 10)), Some(0.2));
        let no_host = ok & !CVTimeStampFlags::HostTimeValid.0;
        for bad in [
            stamp(0, 600, 125, 10),
            stamp(no_host, 600, 125, 10),
            stamp(ok, 0, 125, 10),
            stamp(ok, 600, 125, 0),
            stamp(ok, 600, -1, 10),
        ] {
            assert_eq!(video_time(&bad), None);
        }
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

    static WOKEN: AtomicU32 = AtomicU32::new(0);

    fn woken() {
        WOKEN.fetch_add(1, Ordering::Relaxed);
    }

    /// The main display's link runs once read, its clock moving on one refresh at a time a
    /// refresh or so ahead; it wakes the main thread at each refresh only while it drives, and
    /// stops when nothing is paced by it. A machine whose main display gives no refresh clock
    /// (a runner with no display) records a skip in the file `OPENLAB_TEST_SKIPS` names
    /// (`scripts/rust-checks.sh`), and fails where skips are not recorded.
    #[test]
    fn the_main_displays_link_reads_its_refreshes_and_drives_the_frames_while_paced() {
        let main = objc2_core_graphics::CGMainDisplayID();
        let mut clocks = DisplayClocks::waking(woken);
        let wait_for = |clocks: &mut DisplayClocks| {
            let mut r = clocks.read("main", main);
            while r == Refresh::Pending {
                std::thread::sleep(Duration::from_millis(5));
                r = clocks.read("main", main);
            }
            r
        };
        let first = wait_for(&mut clocks);
        let Refresh::At { time: a, lead } = first else {
            return skipped(&format!(
                "the main display gives no refresh clock: {first:?}"
            ));
        };
        // The refresh a frame drawn now is shown at: ahead of now, by a few refreshes at most.
        assert!((-0.05..0.1).contains(&lead), "{lead}");
        assert!(!clocks.driving(), "read, not yet driving");
        clocks.pace_by(&["main"], true);
        assert!(clocks.driving());
        let from = WOKEN.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(200));
        let woke = WOKEN.load(Ordering::Relaxed) - from;
        let Refresh::At { time: b, .. } = clocks.read("main", main) else {
            panic!("the main display's clock went away");
        };
        assert!(b > a, "{a} then {b}");
        // About one wake a refresh: 200 ms at 24 to 240 Hz.
        assert!((3..=60).contains(&woke), "{woke} wakes in 200 ms");
        // Nothing paced by it: stopped, and no more wakes.
        clocks.pace_by(&[], false);
        assert!(!clocks.driving());
        let link = clocks.links.get("main").and_then(Option::as_ref).unwrap();
        assert!(link.started.is_none() && !link.link.is_running());
        std::thread::sleep(Duration::from_millis(50));
        let from = WOKEN.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(WOKEN.load(Ordering::Relaxed), from);
        // Read again (a picture paced by it again): started again, its stale refresh not
        // taken, a new one read.
        let again = wait_for(&mut clocks);
        assert!(
            matches!(again, Refresh::At { time, .. } if time > b),
            "{again:?}"
        );
        clocks.keep(&[]);
        assert!(clocks.links.is_empty());
    }

    /// Records a skip of the running test and why in the file `OPENLAB_TEST_SKIPS` names, or
    /// fails without one: a skip happens only where it is reported.
    fn skipped(why: &str) {
        use std::io::Write;
        let test = std::thread::current()
            .name()
            .unwrap_or("a refresh test")
            .to_owned();
        let Some(file) = std::env::var_os("OPENLAB_TEST_SKIPS") else {
            panic!("{why} (set OPENLAB_TEST_SKIPS to record this as a skip)");
        };
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .unwrap();
        // One write per line: tests running at once never mix their lines.
        out.write_all(format!("skip {test}: {why}\n").as_bytes())
            .unwrap();
    }
}
