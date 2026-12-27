// SPDX-License-Identifier: GPL-3.0-or-later

//! A thread that does long sums nobody waits for gives way to those that play the show.

/// Puts the calling thread behind the others from now on. Refused, it keeps the usual priority:
/// nothing depends on it. Does nothing where neither system below is.
pub fn give_way() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
        }
        // SAFETY: it takes two numbers and changes the calling thread alone.
        let _ = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn SetThreadPriority(thread: *mut std::ffi::c_void, priority: i32) -> i32;
        }
        // SAFETY: the pseudo handle of the calling thread, which needs no closing.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
    }
}

/// Below what a person waits for, and not so low that a Mac on its battery hardly runs it.
#[cfg(target_os = "macos")]
const QOS_CLASS_UTILITY: u32 = 0x11;
#[cfg(windows)]
const THREAD_PRIORITY_LOWEST: i32 = -2;

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    #[test]
    fn a_thread_that_gives_way_stands_behind_the_others_and_changes_no_other() {
        #[cfg(target_os = "macos")]
        fn now() -> i64 {
            unsafe extern "C" {
                fn qos_class_self() -> u32;
            }
            // SAFETY: it takes nothing and reads the calling thread's class.
            i64::from(unsafe { qos_class_self() })
        }
        #[cfg(windows)]
        fn now() -> i64 {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetCurrentThread() -> *mut std::ffi::c_void;
                fn GetThreadPriority(thread: *mut std::ffi::c_void) -> i32;
            }
            // SAFETY: the pseudo handle of the calling thread.
            i64::from(unsafe { GetThreadPriority(GetCurrentThread()) })
        }
        #[cfg(target_os = "macos")]
        let wanted = i64::from(super::QOS_CLASS_UTILITY);
        #[cfg(windows)]
        let wanted = i64::from(super::THREAD_PRIORITY_LOWEST);
        let before = now();
        let there = std::thread::spawn(|| {
            super::give_way();
            now()
        });
        assert_eq!(there.join().unwrap(), wanted);
        assert_eq!(now(), before);
        assert_ne!(before, wanted);
    }
}
