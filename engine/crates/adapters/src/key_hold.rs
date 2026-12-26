// SPDX-License-Identifier: GPL-3.0-or-later

//! The keys that switch away from openLab, held in Show Mode while one of this process's windows is in
//! front: Alt+Tab, Alt+Esc, Ctrl+Esc and Windows+Tab.
//!
//! Which presses those are is decided by [`Filter`], which is pure. The rest is Windows': a low-level
//! keyboard hook sees every key on the computer before any program does, so a slow one delays them
//! all, GO and Esc included, and the system drops one that is too slow without saying so. It
//! therefore has a thread of its own that does nothing else, and takes no lock, allocates nothing and
//! writes nothing. Every other key goes on untouched.
//!
//! No modifier is ever held, the Windows key included: the system would not know it is down, and a key
//! pressed with it would reach openLab as a plain one (Windows+L as the hotkey L, Windows+Space as GO).
//! So the Windows key still opens Start. Task Manager's key (Ctrl+Shift+Esc), Ctrl+Alt+Del and Alt+F4 are
//! never held either, and the hook ends with the process however it ends.

/// Virtual-key codes of the keys looked at.
const TAB: u32 = 0x09;
const ESC: u32 = 0x1B;

/// What the system has as a key goes down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Now {
    /// A window of this process is in front.
    pub front: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    /// Either Windows key.
    pub win: bool,
    /// The key itself is down already: an earlier press of it went on to the system.
    pub seen: bool,
}

/// A key kept down repeats, first after a second at most: a press this soon (ms) after one that was held, with no
/// key-up between them, is that key still down.
const REPEATS_WITHIN: u32 = 1100;

/// Decides which presses are held back, each from what the system has at that moment. All it remembers is when a
/// press was last held, so that its key-up and its repeats are too: Ctrl let go before Esc must not make a panic of
/// the Esc still down. A key-up that got lost (the lock screen has it) costs no more than that time.
#[derive(Clone, Copy, Debug, Default)]
pub struct Filter {
    tab_held: Option<u32>,
    esc_held: Option<u32>,
}

impl Filter {
    /// Whether this press (`down`) or key-up is to be held back, `at` this time (ms, which may wrap round). `now` is
    /// asked only for a press that could be.
    pub fn holds(&mut self, key: u32, down: bool, at: u32, now: impl FnOnce() -> Now) -> bool {
        let held = match key {
            TAB => &mut self.tab_held,
            ESC => &mut self.esc_held,
            _ => return false,
        };
        if !down {
            return held.take().is_some();
        }
        if held.is_some_and(|last| at.wrapping_sub(last) < REPEATS_WITHIN) {
            *held = Some(at);
            return true;
        }
        let now = now();
        let hold = now.front && switches_away(key, now);
        // A key the system has down is to come up for it, or it would take it for stuck.
        *held = (hold && !now.seen).then_some(at);
        hold
    }
}

/// Whether the system takes this press to switch programs or to open Start.
fn switches_away(key: u32, now: Now) -> bool {
    match key {
        TAB => now.alt || now.win,
        // Not Ctrl+Shift+Esc (Task Manager), and never Esc by itself (panic).
        ESC => (now.alt && !now.ctrl) || (now.ctrl && !now.alt && !now.shift),
        _ => false,
    }
}

#[cfg(windows)]
pub use hook::KeyHold;
#[cfg(windows)]
pub use hook::hold;

/// The keys being held; dropped, they are the system's again.
#[cfg(not(windows))]
#[derive(Debug)]
pub struct KeyHold;

/// Holds the keys until what it gives back is dropped. `refused` is told, on another thread, if
/// the system does not allow it. Windows' own: elsewhere it does nothing.
#[cfg(not(windows))]
pub fn hold(_refused: impl FnOnce(std::io::Error) + Send + 'static) -> std::io::Result<KeyHold> {
    Ok(KeyHold)
}

#[cfg(windows)]
mod hook {
    use std::cell::Cell;
    use std::io;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, SetThreadPriority,
        THREAD_PRIORITY_HIGHEST,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HC_ACTION,
        KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_UP, MSG, PM_NOREMOVE, PeekMessageW,
        PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
    };

    use super::{Filter, Now};

    thread_local! {
        /// The hook thread's own: the system calls the hook on the thread that put it in.
        static FILTER: Cell<Filter> = const { Cell::new(Filter { tab_held: None, esc_held: None }) };
    }

    #[derive(Debug, Default)]
    struct Shared {
        /// The hook's thread, once a message can reach it.
        thread: AtomicU32,
        over: AtomicBool,
    }

    /// The keys being held; dropped, they are the system's again.
    #[derive(Debug)]
    pub struct KeyHold(Arc<Shared>);

    impl Drop for KeyHold {
        fn drop(&mut self) {
            // Either the thread reads this before it waits, or its number is here to be told by.
            self.0.over.store(true, Ordering::SeqCst);
            let thread = self.0.thread.load(Ordering::SeqCst);
            if thread != 0 {
                // SAFETY: plain numbers; a thread that has ended refuses the message. Not waited for.
                let _ = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    /// Holds the keys until what it gives back is dropped. `refused` is told, on another thread,
    /// if the system does not allow it.
    pub fn hold(refused: impl FnOnce(io::Error) + Send + 'static) -> io::Result<KeyHold> {
        let shared = Arc::new(Shared::default());
        let ours = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("openlab-keys".into())
            .spawn(move || {
                if let Err(e) = run(&ours) {
                    refused(e);
                }
            })?;
        Ok(KeyHold(shared))
    }

    fn run(shared: &Shared) -> io::Result<()> {
        let mut message = MSG::default();
        // SAFETY: `message` is a valid out-pointer; the call gives this thread a message queue, which it
        // must have before its number is told.
        let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
        // SAFETY: takes nothing and gives back a plain number.
        shared
            .thread
            .store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        if shared.over.load(Ordering::SeqCst) {
            return Ok(());
        }
        // A computer busy with something else must not make the hook late. Refused, it is the usual priority.
        // SAFETY: the pseudo handle of this thread, which needs no closing.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        // SAFETY: this program's own module, which stays loaded.
        let module = unsafe { GetModuleHandleW(None) }?;
        // SAFETY: `on_key` has the signature a hook of this kind is called with, is in `module`, and lives as
        // long as the process; the hook is taken out below, by the thread that put it in.
        let hook = unsafe {
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(HINSTANCE(module.0)), 0)
        }?;
        // The system calls the hook while this waits. It ends on `WM_QUIT` (0) or an error (-1).
        // SAFETY: `message` is a valid out-pointer.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {}
        // SAFETY: the hook put in above, taken out once.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
        Ok(())
    }

    /// Whether the key is down as the system has it: before the press the hook is asked about, and without
    /// any that was held back.
    fn is_down(key: VIRTUAL_KEY) -> bool {
        // SAFETY: takes a plain number and gives one back.
        unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
    }

    /// Whether the window in front is one of this process.
    fn in_front() -> bool {
        // SAFETY: takes nothing; it may give back none.
        let window = unsafe { GetForegroundWindow() };
        if window.is_invalid() {
            return false;
        }
        let mut process = 0;
        // SAFETY: a window's handle, which may be gone by now (then nothing is written), and a valid
        // out-pointer.
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        // SAFETY: takes nothing and gives back a plain number.
        process == unsafe { GetCurrentProcessId() }
    }

    /// The hook. What it asks the system for is read at once and waits for no other program; it asks only for a
    /// press of Tab or Esc.
    unsafe extern "system" fn on_key(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            // SAFETY: with this code `data` points at the key's structure, valid for the call.
            let key = unsafe { *(data.0 as *const KBDLLHOOKSTRUCT) };
            let mut filter = FILTER.get();
            let down = !key.flags.contains(LLKHF_UP);
            let holds = filter.holds(key.vkCode, down, key.time, || Now {
                front: in_front(),
                alt: key.flags.contains(LLKHF_ALTDOWN),
                ctrl: is_down(VK_CONTROL),
                shift: is_down(VK_SHIFT),
                win: is_down(VK_LWIN) || is_down(VK_RWIN),
                seen: u16::try_from(key.vkCode).is_ok_and(|key| is_down(VIRTUAL_KEY(key))),
            });
            FILTER.set(filter);
            if holds {
                return LRESULT(1);
            }
        }
        // SAFETY: passes on what the system gave; the first argument is ignored.
        unsafe { CallNextHookEx(None, code, message, data) }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::mpsc;
        use std::time::Duration;

        use super::*;

        /// Put in and taken out again, the thread ends: `refused`, which it owns, goes with it. Nothing
        /// may be refused.
        #[test]
        fn the_hook_goes_in_and_comes_out() {
            let (tx, rx) = mpsc::channel::<String>();
            let held = hold(move |e| tx.send(e.to_string()).unwrap()).unwrap();
            drop(held);
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(20)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPACE: u32 = 0x20;
    const LETTER_L: u32 = 0x4C;
    const F4: u32 = 0x73;
    const LEFT_WIN: u32 = 0x5B;
    const RIGHT_WIN: u32 = 0x5C;
    /// Shift, Ctrl and Alt, as a hook is told them: each side has a code of its own.
    const MODIFIERS: std::ops::RangeInclusive<u32> = 0xA0..=0xA5;
    const NONE: Now = Now {
        front: true,
        alt: false,
        ctrl: false,
        shift: false,
        win: false,
        seen: false,
    };
    const ALT: Now = Now { alt: true, ..NONE };
    const CTRL: Now = Now { ctrl: true, ..NONE };
    const WIN: Now = Now { win: true, ..NONE };

    fn press(filter: &mut Filter, key: u32, now: Now) -> bool {
        filter.holds(key, true, 0, || now)
    }

    fn up(filter: &mut Filter, key: u32) -> bool {
        filter.holds(key, false, 0, || panic!("asked of a key-up"))
    }

    #[test]
    fn the_keys_that_switch_away_are_held_and_no_other() {
        let shift = |now: Now| Now { shift: true, ..now };
        let both = Now { ctrl: true, ..ALT };
        for (key, now, held) in [
            (TAB, ALT, true),
            (TAB, shift(ALT), true),
            (TAB, both, true),
            (TAB, WIN, true),
            (ESC, ALT, true),
            (ESC, CTRL, true),
            // Panic, Task Manager, and what the app's windows do with Tab.
            (ESC, NONE, false),
            (ESC, WIN, false),
            (ESC, shift(NONE), false),
            (ESC, shift(CTRL), false),
            (ESC, both, false),
            (TAB, NONE, false),
            (TAB, CTRL, false),
            // GO, and closing a window, whatever is held with them.
            (SPACE, NONE, false),
            (SPACE, ALT, false),
            (F4, ALT, false),
        ] {
            let mut filter = Filter::default();
            assert_eq!(press(&mut filter, key, now), held, "{key:#x} {now:?}");
            assert_eq!(up(&mut filter, key), held, "its key-up: {key:#x} {now:?}");
        }
    }

    /// Held back, the Windows key would be unknown to the system, and Windows+L would reach openLab as the
    /// hotkey L, Windows+Space as GO.
    #[test]
    fn no_modifier_is_held_so_a_key_pressed_with_the_windows_key_is_no_plain_one() {
        let mut filter = Filter::default();
        for key in MODIFIERS.chain([LEFT_WIN, RIGHT_WIN]) {
            for now in [NONE, ALT, CTRL, WIN] {
                assert!(!press(&mut filter, key, now), "{key:#x} {now:?}");
                assert!(!up(&mut filter, key), "{key:#x}");
            }
        }
        for key in [LETTER_L, SPACE] {
            assert!(!press(&mut filter, key, WIN), "the system's own to take");
            assert!(!up(&mut filter, key));
        }
    }

    #[test]
    fn with_another_program_in_front_nothing_is_held() {
        let behind = |now: Now| Now {
            front: false,
            ..now
        };
        let mut filter = Filter::default();
        for (key, now) in [(TAB, ALT), (TAB, WIN), (ESC, ALT), (ESC, CTRL)] {
            assert!(!press(&mut filter, key, behind(now)));
            assert!(!up(&mut filter, key));
        }
    }

    #[test]
    fn a_press_the_system_saw_comes_up_for_it_too() {
        let mut filter = Filter::default();
        assert!(!press(&mut filter, TAB, NONE));
        // Tab still down and repeating as Alt goes down: no switching, but the system has Tab down.
        assert!(press(&mut filter, TAB, Now { seen: true, ..ALT }));
        assert!(!up(&mut filter, TAB));
    }

    #[test]
    fn a_plain_esc_or_tab_passes_whatever_was_held_before_it() {
        for (key, with) in [(ESC, CTRL), (ESC, ALT), (TAB, ALT), (TAB, WIN)] {
            let mut filter = Filter::default();
            assert!(press(&mut filter, key, with));
            assert!(up(&mut filter, key));
            assert!(!press(&mut filter, key, NONE), "at once: {key:#x}");
            assert!(!up(&mut filter, key), "{key:#x}");
        }
    }

    /// The modifier let go first, the key still down repeats as a plain one: Esc would be a panic.
    #[test]
    fn a_held_key_that_repeats_without_its_modifier_stays_held() {
        for (key, with) in [(ESC, CTRL), (ESC, ALT), (TAB, ALT), (TAB, WIN)] {
            let mut filter = Filter::default();
            // The time wraps round on the way.
            let start = u32::MAX - 700;
            assert!(filter.holds(key, true, start, || with));
            for repeat in 0..60 {
                let at = start.wrapping_add(1000 + 33 * repeat);
                assert!(filter.holds(key, true, at, || NONE), "{key:#x} {repeat}");
            }
            assert!(up(&mut filter, key));
            assert!(!press(&mut filter, key, NONE), "{key:#x}");
            // Its key-up lost: held for no longer than a repeat takes.
            assert!(!up(&mut filter, key));
            assert!(filter.holds(key, true, 5000, || with));
            assert!(!filter.holds(key, true, 5000 + REPEATS_WITHIN, || NONE));
        }
    }
}
