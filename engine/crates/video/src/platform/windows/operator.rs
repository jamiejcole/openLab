// SPDX-License-Identifier: GPL-3.0-or-later

//! The operator's app keeps the keys: a click on a stage brings it forward, so Esc then
//! panics, and whatever else made a window of the stage host the foreground one is undone at
//! the next poll.

use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FALSE, HWND, LPARAM, TRUE};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetForegroundWindow, GetWindow, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
};
use windows::core::BOOL;

thread_local! {
    /// The operator's app (the engine's app connection's process), on the main thread.
    static OPERATOR: Cell<Option<u32>> = const { Cell::new(None) };
    /// When the keys were last handed on, so a handover the system refuses is not asked again
    /// every frame.
    static HANDED: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// The least time between two handovers the stage host makes by itself.
const HANDOVER_EVERY: Duration = Duration::from_millis(250);

/// The operator's app is now the process `pid` (`None`: none known).
pub fn set(pid: Option<u32>) {
    OPERATOR.with(|o| o.set(pid));
}

/// The process whose window has the keys, 0 while none has.
fn foreground() -> u32 {
    let mut pid = 0;
    // SAFETY: plain queries; a window gone meanwhile leaves the process 0.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid
}

/// Whether the operator's app is the front application; true when none is known.
pub fn in_front() -> bool {
    OPERATOR
        .with(Cell::get)
        .is_none_or(|pid| foreground() == pid)
}

/// The operator's app comes forward with the keys; nothing is done when it has them already, or
/// when it is not known.
pub fn hand_keys() {
    HANDED.with(|h| h.set(Some(Instant::now())));
    let Some(pid) = OPERATOR.with(Cell::get) else {
        return;
    };
    if foreground() == pid {
        return;
    }
    let Some(window) = main_window(pid) else {
        return;
    };
    // SAFETY: plain calls on another process's window, neither of which waits for it. The
    // system allows the first since the click that led here was this process's.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        let _ = SetForegroundWindow(window);
    }
}

/// From every poll: a window of the stage host never keeps the keys for longer than a frame or
/// two, whatever gave them to it.
pub fn keep_keys() {
    // SAFETY: a plain query.
    if foreground() == unsafe { GetCurrentProcessId() }
        && HANDED.with(|h| h.get().is_none_or(|t| t.elapsed() >= HANDOVER_EVERY))
    {
        hand_keys();
    }
}

/// The front main window (visible, owned by no other) of process `pid`.
fn main_window(pid: u32) -> Option<HWND> {
    struct Search {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the one `main_window` passed, alive and used by nothing else for
        // the enumeration; the rest are plain queries.
        unsafe {
            let search = &mut *(search.0 as *mut Search);
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            let owned = GetWindow(window, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if pid == search.pid && IsWindowVisible(window).as_bool() && !owned {
                search.found = Some(window);
                return FALSE;
            }
        }
        TRUE
    }
    let mut search = Search { pid, found: None };
    // SAFETY: the enumeration (front window first) is over before the call returns; an error is
    // the callback's own early end.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut search as isize));
    }
    search.found
}
