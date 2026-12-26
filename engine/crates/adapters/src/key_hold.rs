// SPDX-License-Identifier: GPL-3.0-or-later

//! The keys that switch away from openLab, held in Show Mode: Alt+Tab, Alt+Esc, Ctrl+Esc and the
//! Windows key, with all it starts (Windows+Tab), while one of this process's windows is in front.
//!
//! Which keys those are is decided by [`Filter`], which is pure. The rest is Windows': a low-level
//! keyboard hook sees every key on the computer before any program does, so a slow one delays them
//! all, GO and Esc included, and the system drops one that is too slow without saying so. It
//! therefore has a thread of its own that does nothing else, and takes no lock, allocates nothing and
//! writes nothing. Every other key goes on untouched. Task Manager's key (Ctrl+Shift+Esc),
//! Ctrl+Alt+Del and Alt+F4 are never held, and the hook ends with the process however it ends.

/// Virtual-key codes of the keys looked at.
const TAB: u32 = 0x09;
const ESC: u32 = 0x1B;
const LEFT_WIN: u32 = 0x5B;
const RIGHT_WIN: u32 = 0x5C;
/// In the order of [`Filter::keys`].
const LOOKED_AT: [u32; 4] = [TAB, ESC, LEFT_WIN, RIGHT_WIN];

/// A key held down repeats at least this often, in milliseconds: the longest wait before the first
/// repeat a keyboard can be set to is a second.
const REPEATS_WITHIN: u32 = 1100;

/// The modifiers down as a key goes down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

/// What became of a key's last press, until it comes up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Press {
    #[default]
    Up,
    /// It went on to the system.
    Passed,
    /// It was held back, last at this time in milliseconds.
    Held(u32),
}

/// Decides which keys are held back. A key-up is held only when its press was, so that the system never
/// takes a key for held down, or let go, that is not.
#[derive(Clone, Copy, Debug, Default)]
pub struct Filter {
    keys: [Press; LOOKED_AT.len()],
}

impl Filter {
    /// `down`: whether the key of this code is down as the hook goes in. The system saw that press, so it
    /// is to see its repeats and its key-up.
    pub fn new(down: impl Fn(u32) -> bool) -> Self {
        Self {
            keys: LOOKED_AT.map(|key| if down(key) { Press::Passed } else { Press::Up }),
        }
    }

    /// Whether this is a key any of whose presses can be held. Asked first: nothing else is looked at for
    /// any other key.
    pub fn looks_at(key: u32) -> bool {
        LOOKED_AT.contains(&key)
    }

    /// Whether this press (`down`) or key-up at `time` (milliseconds) is to be held back. `now`, asked only for
    /// a press that could be, tells whether the keys are held now (a window of this process in front) and the
    /// modifiers down.
    pub fn holds(
        &mut self,
        key: u32,
        down: bool,
        time: u32,
        now: impl FnOnce() -> (bool, Mods),
    ) -> bool {
        let at = LOOKED_AT.iter().position(|k| *k == key);
        let Some(press) = at.and_then(|at| self.keys.get_mut(at)) else {
            return false;
        };
        if !down {
            return matches!(std::mem::take(press), Press::Held(_));
        }
        let hold = match *press {
            Press::Passed => false,
            // The rest of a held press, whatever was let go of since: with Ctrl up first, the Esc of
            // Ctrl+Esc is no panic. Only for so long, as a key-up can be lost (the lock screen has it),
            // and an Esc by itself is never to be held.
            Press::Held(last) if time.wrapping_sub(last) <= REPEATS_WITHIN => true,
            Press::Held(_) | Press::Up => {
                let (front, mods) = now();
                front && switches_away(key, mods)
            }
        };
        *press = if hold {
            Press::Held(time)
        } else {
            Press::Passed
        };
        hold
    }
}

/// Whether the system takes this press to switch programs or to open Start.
fn switches_away(key: u32, mods: Mods) -> bool {
    match key {
        TAB => mods.alt,
        // Not Ctrl+Shift+Esc (Task Manager), and never Esc by itself (panic).
        ESC => (mods.alt && !mods.ctrl) || (mods.ctrl && !mods.alt && !mods.shift),
        LEFT_WIN | RIGHT_WIN => true,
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
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HC_ACTION,
        KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_UP, MSG, PM_NOREMOVE, PeekMessageW,
        PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
    };

    use super::{Filter, Mods};

    thread_local! {
        /// The hook thread's own: the system calls the hook on the thread that put it in.
        static FILTER: Cell<Filter> = const { Cell::new(Filter { keys: [super::Press::Up; 4] }) };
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
        FILTER.set(Filter::new(is_down));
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

    /// Whether the key is down as the system has it.
    fn is_down(key: u32) -> bool {
        // SAFETY: takes a plain number and gives one back.
        i32::try_from(key).is_ok_and(|key| unsafe { GetAsyncKeyState(key) } < 0)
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
    /// press of one of the few keys looked at.
    unsafe extern "system" fn on_key(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            // SAFETY: with this code `data` points at the key's structure, valid for the call.
            let key = unsafe { *(data.0 as *const KBDLLHOOKSTRUCT) };
            if Filter::looks_at(key.vkCode) {
                let down = !key.flags.contains(LLKHF_UP);
                let mut filter = FILTER.get();
                let holds = filter.holds(key.vkCode, down, key.time, || {
                    let mods = Mods {
                        alt: key.flags.contains(LLKHF_ALTDOWN),
                        ctrl: is_down(u32::from(VK_CONTROL.0)),
                        shift: is_down(u32::from(VK_SHIFT.0)),
                    };
                    (in_front(), mods)
                });
                FILTER.set(filter);
                if holds {
                    return LRESULT(1);
                }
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
    const F4: u32 = 0x73;
    const NONE: Mods = Mods {
        alt: false,
        ctrl: false,
        shift: false,
    };
    const ALT: Mods = Mods { alt: true, ..NONE };
    const CTRL: Mods = Mods { ctrl: true, ..NONE };

    fn press(filter: &mut Filter, key: u32, time: u32, mods: Mods) -> bool {
        filter.holds(key, true, time, || (true, mods))
    }

    fn up(filter: &mut Filter, key: u32) -> bool {
        filter.holds(key, false, 0, || panic!("asked of a key-up"))
    }

    #[test]
    fn the_keys_that_switch_away_are_held_and_no_other() {
        let shift = |mods: Mods| Mods {
            shift: true,
            ..mods
        };
        let both = Mods { ctrl: true, ..ALT };
        for (key, mods, held) in [
            (TAB, ALT, true),
            (TAB, shift(ALT), true),
            (TAB, both, true),
            (ESC, ALT, true),
            (ESC, CTRL, true),
            (LEFT_WIN, NONE, true),
            (RIGHT_WIN, NONE, true),
            // Panic, Task Manager, and what the app's windows do with Tab.
            (ESC, NONE, false),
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
            assert_eq!(press(&mut filter, key, 0, mods), held, "{key:#x} {mods:?}");
            assert_eq!(up(&mut filter, key), held, "its key-up: {key:#x} {mods:?}");
        }
    }

    #[test]
    fn with_another_program_in_front_nothing_is_held() {
        let mut filter = Filter::default();
        for key in LOOKED_AT {
            assert!(!filter.holds(key, true, 0, || (false, ALT)));
            // openLab came to the front meanwhile: the system saw the press, so it sees the rest.
            assert!(!press(&mut filter, key, 500, ALT));
            assert!(!up(&mut filter, key));
            assert!(press(&mut filter, key, 600, ALT));
        }
    }

    #[test]
    fn a_key_down_as_the_hook_goes_in_is_let_go_as_the_system_expects() {
        let mut filter = Filter::new(|key| key == LEFT_WIN);
        assert!(!press(&mut filter, LEFT_WIN, 0, NONE));
        assert!(!up(&mut filter, LEFT_WIN));
        assert!(press(&mut filter, LEFT_WIN, 10, NONE));
        assert!(up(&mut filter, LEFT_WIN));
    }

    #[test]
    fn the_rest_of_a_held_ctrl_esc_is_no_panic_but_the_next_esc_is() {
        let mut filter = Filter::default();
        assert!(press(&mut filter, ESC, u32::MAX - 100, CTRL));
        // Ctrl is up, Esc still down and repeating, over the clock's turn.
        assert!(press(&mut filter, ESC, 400, NONE));
        assert!(press(&mut filter, ESC, 433, NONE));
        assert!(up(&mut filter, ESC));
        assert!(!press(&mut filter, ESC, 440, NONE));
        assert!(!up(&mut filter, ESC));
        // Its key-up was lost: a later Esc is a press of its own.
        assert!(press(&mut filter, ESC, 1000, CTRL));
        assert!(!press(&mut filter, ESC, 1000 + REPEATS_WITHIN + 1, NONE));
    }
}
