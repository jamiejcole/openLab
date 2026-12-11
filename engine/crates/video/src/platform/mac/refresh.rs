// SPDX-License-Identifier: GPL-3.0-or-later

//! Each display's own clock, for pictures on the video clock (QLab 5 manual p. 211): a Core
//! Video display link per display, read as its video time at the last refresh. The video time
//! moves on by the display's nominal refresh period at every refresh, so a picture paced by it
//! moves on one refresh at a time however far the display's real rate is from the audio
//! device's.
//!
//! Core Video's display link is deprecated from macOS 15 for AppKit's, which needs macOS 14;
//! openLab runs from macOS 12, so it keeps Core Video's.
#![allow(deprecated)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGDirectDisplayID;
use objc2_core_video::{
    CVDisplayLink, CVOptionFlags, CVReturn, CVTimeStamp, CVTimeStampFlags, kCVReturnSuccess,
};

use crate::host::Refresh;

/// How long a new display link may take to report its first refresh before its display is
/// taken to give no refresh clock.
const FIRST_REFRESH_WITHIN: Duration = Duration::from_secs(1);

/// What a display link's callback last saw: its video time at that refresh in seconds, as the
/// bits of an `f64`; NaN until a refresh gives a valid one (or after one that gave none).
type Seen = AtomicU64;

/// One display's link.
struct Link {
    link: CFRetained<CVDisplayLink>,
    /// Written by the link's callback on Core Video's thread; never freed (see `make_link`).
    seen: &'static Seen,
    made: Instant,
}

/// The display links made so far, by display id; `None`: the display has none (it was asked
/// and refused).
#[derive(Default)]
pub struct DisplayClocks {
    links: HashMap<String, Option<Link>>,
}

/// The display link's callback, on Core Video's thread at each refresh: it stores the refresh's
/// video time for `read`. Only an atomic store; it cannot panic.
unsafe extern "C-unwind" fn on_refresh(
    _link: NonNull<CVDisplayLink>,
    now: NonNull<CVTimeStamp>,
    _output: NonNull<CVTimeStamp>,
    _flags: CVOptionFlags,
    _flags_out: NonNull<CVOptionFlags>,
    user: *mut c_void,
) -> CVReturn {
    // SAFETY: Core Video passes a valid time stamp for the call, and `user` is the `Seen` that
    // `make_link` leaked for this link, alive for the rest of the process.
    let (now, seen) = unsafe { (now.as_ref(), &*user.cast::<Seen>()) };
    let t = match video_time(kCVReturnSuccess, now) {
        Refresh::At(t) => t,
        _ => f64::NAN,
    };
    seen.store(t.to_bits(), Ordering::Release);
    kCVReturnSuccess
}

impl DisplayClocks {
    /// Display `id` (CoreGraphics `cg`) has a running link from now on, if it can.
    pub fn watch(&mut self, id: &str, cg: CGDirectDisplayID) {
        // Looked up first: this runs on every read, and a new key is a new string.
        if !self.links.contains_key(id) {
            self.links.insert(id.to_owned(), make_link(cg));
        }
    }

    /// Display `id`'s (CoreGraphics `cg`) clock now: its video time at its last refresh, in
    /// seconds; [`Refresh::Pending`] while a new link has yet to report one;
    /// [`Refresh::None`] when it has no link or the link gives no video time.
    pub fn read(&mut self, id: &str, cg: CGDirectDisplayID) -> Refresh {
        self.watch(id, cg);
        let Some(Some(link)) = self.links.get(id) else {
            return Refresh::None;
        };
        let t = f64::from_bits(link.seen.load(Ordering::Acquire));
        if t.is_finite() {
            Refresh::At(t)
        } else if link.made.elapsed() < FIRST_REFRESH_WITHIN {
            Refresh::Pending
        } else {
            Refresh::None
        }
    }

    /// Lets go of the links of displays not in `ids` (unplugged).
    pub fn keep(&mut self, ids: &[&str]) {
        self.links.retain(|id, link| {
            let kept = ids.contains(&id.as_str());
            if let (false, Some(l)) = (kept, link) {
                l.link.stop();
            }
            kept
        });
    }
}

impl Drop for DisplayClocks {
    fn drop(&mut self) {
        for l in self.links.values().flatten() {
            l.link.stop();
        }
    }
}

/// A running display link for display `cg`, if it has one. Its callback's `Seen` is leaked:
/// Core Video may still be running the callback as the link is stopped and released, so it
/// is never freed (eight bytes for each display a link is made for).
fn make_link(cg: CGDirectDisplayID) -> Option<Link> {
    let mut raw: *mut CVDisplayLink = std::ptr::null_mut();
    // SAFETY: `raw` is a valid out pointer; a link made is returned with a +1 reference.
    let made = unsafe { CVDisplayLink::create_with_cg_display(cg, NonNull::from(&mut raw)) };
    if made != kCVReturnSuccess {
        return None;
    }
    // SAFETY: a successful create returns a link owned by the caller (the Create rule).
    let link = unsafe { CFRetained::from_raw(NonNull::new(raw)?) };
    let seen: &'static Seen = Box::leak(Box::new(AtomicU64::new(f64::NAN.to_bits())));
    let user = std::ptr::from_ref(seen).cast_mut().cast::<c_void>();
    // SAFETY: `on_refresh` only reads its time stamp and stores into `user`, a `Seen` that
    // lives for the rest of the process.
    let set = unsafe { link.set_output_callback(Some(on_refresh), user) };
    (set == kCVReturnSuccess && link.start() == kCVReturnSuccess).then(|| Link {
        link,
        seen,
        made: Instant::now(),
    })
}

/// The video time `now` gives (from a read that returned `r`) at its last refresh, in seconds.
fn video_time(r: CVReturn, now: &CVTimeStamp) -> Refresh {
    let wanted = CVTimeStampFlags::VideoTimeValid.0 | CVTimeStampFlags::VideoRefreshPeriodValid.0;
    if r != kCVReturnSuccess
        || now.flags & wanted != wanted
        || now.videoTimeScale <= 0
        || now.videoRefreshPeriod <= 0
        || now.videoTime < 0
    {
        return Refresh::None;
    }
    let refreshes = now.videoTime / now.videoRefreshPeriod;
    let t = refreshes as f64 * now.videoRefreshPeriod as f64 / f64::from(now.videoTimeScale);
    if t.is_finite() {
        Refresh::At(t)
    } else {
        Refresh::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_video::CVSMPTETime;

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

    /// The time is the last refresh's, whatever part of a refresh has passed since; a read
    /// with no valid video time or period is no refresh clock.
    #[test]
    fn a_display_reads_as_the_time_of_its_last_refresh_or_none() {
        let ok = CVTimeStampFlags::VideoTimeValid.0 | CVTimeStampFlags::VideoRefreshPeriodValid.0;
        // 60 Hz in a 600 timescale: refreshes every 10 units; 125 units is 12 and a half.
        assert_eq!(
            video_time(kCVReturnSuccess, &stamp(ok, 600, 125, 10)),
            Refresh::At(0.2)
        );
        for bad in [
            stamp(0, 600, 125, 10),
            stamp(ok, 0, 125, 10),
            stamp(ok, 600, 125, 0),
            stamp(ok, 600, -1, 10),
        ] {
            assert_eq!(video_time(kCVReturnSuccess, &bad), Refresh::None);
        }
        assert_eq!(video_time(-6660, &stamp(ok, 600, 125, 10)), Refresh::None);
    }

    /// The main display's link runs and its clock moves on with its refreshes. A machine whose
    /// main display gives no refresh clock (a runner with no display) records a skip in the
    /// file `OPENLAB_TEST_SKIPS` names (`scripts/rust-checks.sh`), and fails where skips are
    /// not recorded.
    #[test]
    fn the_main_displays_clock_reads_and_moves_on() {
        let main = objc2_core_graphics::CGMainDisplayID();
        let mut clocks = DisplayClocks::default();
        clocks.watch("main", main);
        // Its first refresh, within the second a link is given.
        let mut first = clocks.read("main", main);
        while first == Refresh::Pending {
            std::thread::sleep(std::time::Duration::from_millis(5));
            first = clocks.read("main", main);
        }
        let Refresh::At(a) = first else {
            return skipped(&format!(
                "the main display gives no refresh clock: {first:?}"
            ));
        };
        std::thread::sleep(std::time::Duration::from_millis(100));
        let Refresh::At(b) = clocks.read("main", main) else {
            panic!("the main display's clock went away");
        };
        assert!(b > a, "{a} then {b}");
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
