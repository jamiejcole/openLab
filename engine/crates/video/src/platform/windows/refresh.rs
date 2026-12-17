// SPDX-License-Identifier: GPL-3.0-or-later

//! Each display's own clock, for pictures on the video clock: a thread per display that paces a
//! picture waits for each of its refreshes and tells the main thread which refresh a frame
//! drawn now is shown at, and when (`pacing::Shared`). The time moves on by the display's
//! refresh period at every refresh, so a picture paced by it moves on one refresh at a time
//! however far the display's real rate is from the audio device's. A refresh the thread woke
//! too late for is counted, not lost.
//!
//! The thread of the display that drives the frames also wakes the main thread at each refresh
//! (`DisplayClocks::pace_by`), so its frames are drawn one a refresh. A thread runs only while a
//! picture is paced by its display, and ends when its display goes or changes.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIFactory2, IDXGIOutput,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use super::displays::Found;
use crate::host::Refresh;
use crate::platform::pacing::{Shared, reading};

/// Windows' clock in its own ticks.
fn ticks() -> u64 {
    let mut now = 0;
    // SAFETY: the count is written to a local; the call never fails on a Windows openLab runs on.
    let _ = unsafe { QueryPerformanceCounter(&mut now) };
    now.max(0).cast_unsigned()
}

fn ticks_a_second() -> f64 {
    let mut rate = 0;
    // SAFETY: as above.
    let _ = unsafe { QueryPerformanceFrequency(&mut rate) };
    rate as f64
}

/// One display's output, as the thread waiting for its refreshes holds it.
struct Output(IDXGIOutput);

// SAFETY: DXGI's objects may be used from any thread; this one is used by one at a time.
unsafe impl Send for Output {}

/// A clock's thread: what it tells, and whether it is to go on.
struct Running {
    shared: Arc<Shared>,
    go_on: Arc<AtomicBool>,
    started: (Instant, u64),
    /// The last refresh read whole: a read torn by the thread's write gives this.
    last: Option<(f64, u64)>,
}

/// One display's clock, running or not.
struct Clock {
    output: IDXGIOutput,
    /// Seconds from one refresh to the next.
    period: f64,
    running: Option<Running>,
}

impl Clock {
    fn start(&mut self, wake: fn()) {
        let shared = Arc::new(Shared::new(wake));
        let go_on = Arc::new(AtomicBool::new(true));
        let (theirs, until) = (Arc::clone(&shared), Arc::clone(&go_on));
        let (output, period) = (Output(self.output.clone()), self.period);
        let started = std::thread::Builder::new()
            .name("openlab-stage-refresh".into())
            .spawn(move || {
                let output = output;
                count(&output.0, period, &theirs, &until);
            });
        if started.is_ok() {
            self.running = Some(Running {
                shared,
                go_on,
                started: (Instant::now(), ticks()),
                last: None,
            });
        }
    }

    /// Lets its thread end at the next refresh.
    fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            r.shared.drive.store(false, Ordering::Release);
            r.go_on.store(false, Ordering::Release);
        }
    }
}

/// How many refreshes of `period` seconds `waited` seconds since the last one hold, and how long
/// before now the last of them was. The thread wakes late now and then, so a wait that looks
/// short follows one that looked long: each is counted once over the two.
fn refreshes(waited: f64, period: f64) -> (u64, f64) {
    let passed = (waited / period).round();
    let off = waited - passed * period;
    // On time, or nearly: this wake is the refresh, so the count never drifts from the display's
    // real rate. Late by more: the refresh was where the rate puts it.
    (
        passed as u64,
        if off.abs() < period / 4.0 { 0.0 } else { off },
    )
}

/// A wait for a refresh that ends at once so many times in a row has none to wait for.
const MOST_AT_ONCE: u32 = 3;

/// A display's refreshes told to `shared` until `go_on` is cleared.
fn count(output: &IDXGIOutput, period: f64, shared: &Shared, go_on: &AtomicBool) {
    let rate = ticks_a_second();
    let (mut seen, mut at, mut at_once) = (0u64, ticks() as f64 / rate, 0);
    while go_on.load(Ordering::Acquire) {
        // SAFETY: a plain wait on a live output; it ends at the next refresh or fails.
        let refreshed = unsafe { output.WaitForVBlank() }.is_ok();
        let woke = ticks();
        let now = woke as f64 / rate;
        let (passed, ago) = refreshes((now - at).max(0.0), period);
        if !refreshed || passed == 0 {
            at_once += 1;
            if !refreshed || at_once >= MOST_AT_ONCE {
                // A display asleep, or one that has no refresh to wait for: never a busy loop.
                std::thread::sleep(Duration::from_secs_f64(period));
            }
            continue;
        }
        at_once = 0;
        seen = seen.saturating_add(passed);
        at = now - ago;
        // Drawn now, a frame is shown at the next refresh.
        let next = (period - ago).max(0.0) * rate;
        shared.publish((seen + 1) as f64 * period, woke.saturating_add(next as u64));
        if shared.drive.load(Ordering::Acquire) {
            (shared.wake)();
        }
    }
}

/// The clocks made so far, by display id; `None`: the display has none (it was asked and
/// refused).
pub struct DisplayClocks {
    clocks: HashMap<String, Option<Clock>>,
    /// What a driving clock calls at each refresh.
    wake: fn(),
}

impl DisplayClocks {
    /// Clocks whose driving one calls `wake` at each refresh.
    pub fn waking(wake: fn()) -> Self {
        Self {
            clocks: HashMap::new(),
            wake,
        }
    }

    /// The clock of the display `found` now, started if it is stopped: the time of the refresh
    /// a frame drawn now is shown at, and how far ahead that is; [`Refresh::Pending`] while a
    /// started one has yet to see a refresh; [`Refresh::None`] when the display has none.
    pub fn read(&mut self, found: &Found) -> Refresh {
        let id = found.display.id.as_str();
        // Looked up first: this runs on every frame, and a new key is a new string.
        if !self.clocks.contains_key(id) {
            self.clocks.insert(id.to_owned(), make(found));
        }
        let wake = self.wake;
        let Some(Some(clock)) = self.clocks.get_mut(id) else {
            return Refresh::None;
        };
        if clock.running.is_none() {
            clock.start(wake);
        }
        let Some(r) = &mut clock.running else {
            return Refresh::None;
        };
        if let Some(seen) = r.shared.load() {
            r.last = Some(seen);
        }
        let (started, started_ticks) = r.started;
        reading(
            r.last,
            started_ticks,
            (ticks(), ticks_a_second()),
            started.elapsed(),
        )
    }

    /// Only the clocks of `displays` (the displays pictures are paced by now) run; with
    /// `drives`, the first's wakes the main thread at each of its refreshes. Every other stops.
    pub fn pace_by(&mut self, displays: &[&str], drives: bool) {
        for (id, clock) in &mut self.clocks {
            let Some(clock) = clock else { continue };
            match displays.iter().position(|d| d == id) {
                Some(i) => {
                    if let Some(r) = &clock.running {
                        r.shared.drive.store(drives && i == 0, Ordering::Release);
                    }
                }
                None => clock.stop(),
            }
        }
    }

    /// Whether a running clock wakes the main thread at its refreshes.
    pub fn driving(&self) -> bool {
        (self.clocks.values().flatten())
            .filter_map(|c| c.running.as_ref())
            .any(|r| r.shared.drive.load(Ordering::Acquire))
    }

    /// Lets go of the clocks of displays not in `ids` (unplugged, or changed: a new one is made
    /// when it is next read).
    pub fn keep(&mut self, ids: &[&str]) {
        self.clocks.retain(|id, clock| {
            let kept = ids.contains(&id.as_str());
            if let (false, Some(clock)) = (kept, clock) {
                clock.stop();
            }
            kept
        });
    }
}

/// A stopped clock for the display `found`, if its refreshes can be waited for.
fn make(found: &Found) -> Option<Clock> {
    if !(found.rate.is_finite() && found.rate >= 1.0) {
        return None;
    }
    // SAFETY: plain queries of live objects. A factory lists the displays as they are when it is
    // made, so it is made for each clock.
    let output = unsafe {
        let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        (0..)
            .map_while(|n| factory.EnumAdapters1(n).ok())
            .flat_map(|card| (0..).map_while(move |n| card.EnumOutputs(n).ok()))
            .find(|output| {
                output.GetDesc().is_ok_and(|d| {
                    let end = d.DeviceName.iter().position(|c| *c == 0);
                    let name = d.DeviceName.get(..end.unwrap_or(d.DeviceName.len()));
                    String::from_utf16_lossy(name.unwrap_or_default()) == found.device
                })
            })?
    };
    Some(Clock {
        output,
        period: 1.0 / found.rate,
        running: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wake that comes late counts every refresh it slept through, and the next, on time again,
    /// counts only its own: the display's time neither falls behind nor runs ahead.
    #[test]
    fn a_late_wake_counts_every_refresh_it_missed_and_none_twice() {
        let period = 1.0 / 60.0;
        assert_eq!(refreshes(period, period), (1, 0.0));
        assert_eq!(refreshes(period * 3.1, period), (3, 0.0));
        assert_eq!(refreshes(period * 0.01, period).0, 0);
        // Refreshes at 1, 2, 3...; woken at 1.8 (late), 2, 3.4 (late), 4, 5.
        let (mut at, mut seen) = (0.0, 0);
        for woke in [1.8, 2.0, 3.4, 4.0, 5.0] {
            let (passed, ago) = refreshes((woke - at) * period, period);
            if passed > 0 {
                seen += passed;
                at = woke - ago / period;
            }
        }
        assert_eq!(seen, 5);
    }
}
