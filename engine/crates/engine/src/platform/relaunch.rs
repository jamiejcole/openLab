// SPDX-License-Identifier: GPL-3.0-or-later

//! Starting the app again after it crashed. macOS: `open -b <bundle id>`,
//! through Launch Services, so the app is not this process's child and does not inherit
//! anything from it. Plain `open` activates the app, which the operator needs after a crash
//! (keyboard GO must reach it; on macOS 14+ an app launched in the background cannot reliably
//! front itself). Windows: the app's own program, by its whole path, started with nothing of
//! this process's (no handles, no console); the system lets only the process in front give
//! the front away, so the app comes up behind and its window calls for attention instead. An
//! app that is still running is never launched again (#168): the network layer asks
//! [`process_name`] whether the app's process lives (`net::Relaunch`) and decides when; this
//! only does it.

/// Whether `app` can name the app to relaunch (`--relaunch-app`): a bundle identifier on macOS,
/// the whole path of a program elsewhere.
pub fn valid_app(app: &str) -> bool {
    if cfg!(target_os = "macos") {
        valid_bundle_id(app)
    } else {
        valid_program(app)
    }
}

/// Whether `path` can be the app's program: a whole path, ending in `.exe` on Windows, with no
/// NUL and not reading as an option.
pub fn valid_program(path: &str) -> bool {
    let p = std::path::Path::new(path);
    !path.starts_with('-')
        && !path.contains('\0')
        && path.len() <= 32_767
        && p.is_absolute()
        && (!cfg!(windows) || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
}

/// Whether `id` can be a bundle identifier: 1 to 255 of `A-Z a-z 0-9 . -`, not starting with
/// `-` (it is passed to `open` as an argument, and must never read as an option).
pub fn valid_bundle_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// Launches the app `id` names ([`valid_app`]). On macOS it is brought to the front, waiting
/// for `open` to answer. `Err` says why it could not.
pub fn launch(id: &str) -> Result<(), String> {
    imp::launch(id)
}

/// The name of the process with id `pid` (its executable's), `None` when there is no such
/// process or it cannot be read. Compared with the name read at `hello`, so a pid reused by
/// another program does not count as the app still running.
pub fn process_name(pid: u32) -> Option<String> {
    imp::process_name(pid)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::os::raw::{c_int, c_void};

    /// `open`'s arguments. No `-g`: the relaunched app must come to the front.
    pub fn open_args(id: &str) -> [&str; 2] {
        ["-b", id]
    }

    unsafe extern "C" {
        // libproc (in libSystem): the process's name, its length as the result (0: none).
        fn proc_name(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    }

    pub fn process_name(pid: u32) -> Option<String> {
        // 0 is the kernel, and a value over i32::MAX would read as a negative pid.
        let pid = c_int::try_from(pid).ok().filter(|&p| p > 0)?;
        // 2 * MAXCOMLEN + 1 bytes is the most it writes.
        let mut buf = [0u8; 64];
        let size = u32::try_from(buf.len()).ok()?;
        // SAFETY: `buf` is valid and writable for `size` bytes; `proc_name` writes at most that
        // many and has no other preconditions.
        let n = unsafe { proc_name(pid, buf.as_mut_ptr().cast(), size) };
        let n = usize::try_from(n).ok().filter(|&n| n > 0)?;
        let name = buf.get(..n)?;
        Some(String::from_utf8_lossy(name).into_owned())
    }

    pub fn launch(id: &str) -> Result<(), String> {
        let mut command = std::process::Command::new("/usr/bin/open");
        command
            .args(open_args(id))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let status = crate::platform::spawn::spawn(&mut command)
            .and_then(|mut child| child.wait())
            .map_err(|e| format!("open: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("open -b {id}: {status}"))
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt as _;

    type Handle = *mut c_void;

    /// `PROCESS_QUERY_LIMITED_INFORMATION`: all a process's name needs, granted for most
    /// processes of the same user.
    const QUERY_LIMITED: u32 = 0x1000;
    /// `STILL_ACTIVE`: the exit code of a process that has not ended.
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn QueryFullProcessImageNameW(
            process: Handle,
            flags: u32,
            name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    /// An open process handle, closed on drop.
    struct Process(Handle);

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a non-null handle `OpenProcess` gave this value.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    pub fn process_name(pid: u32) -> Option<String> {
        // 0 is the idle process.
        if pid == 0 {
            return None;
        }
        // SAFETY: no pointer arguments; a null answer is checked.
        let handle = unsafe { OpenProcess(QUERY_LIMITED, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let process = Process(handle);
        let mut code = 0u32;
        // SAFETY: `process.0` is a live handle with query rights; `code` is a valid out-pointer.
        let ok = unsafe { GetExitCodeProcess(process.0, &mut code) };
        // An ended process whose object something still holds open is gone all the same.
        if ok == 0 || code != STILL_ACTIVE {
            return None;
        }
        // Windows' longest path, in UTF-16 units.
        let mut buf = vec![0u16; 32_768];
        let mut size = u32::try_from(buf.len()).ok()?;
        // SAFETY: `buf` is writable for `size` units; `size` is in-out and the call writes at
        // most that many.
        let ok = unsafe { QueryFullProcessImageNameW(process.0, 0, buf.as_mut_ptr(), &mut size) };
        if ok == 0 {
            return None;
        }
        let path = buf.get(..usize::try_from(size).ok()?)?;
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(path));
        Some(path.file_name()?.to_string_lossy().into_owned())
    }

    pub fn launch(program: &str) -> Result<(), String> {
        let mut command = std::process::Command::new(program);
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Not waited for: the app runs on its own. Dropping the child closes its handle only.
        crate::platform::spawn::spawn(&mut command)
            .map(drop)
            .map_err(|e| format!("{program}: {e}"))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    pub fn launch(_id: &str) -> Result<(), String> {
        Err("relaunching the app is not available on this platform yet".into())
    }

    /// Not known here: the app counts as gone, as before #168 (and relaunching is not
    /// available here anyway).
    pub fn process_name(_pid: u32) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Elsewhere the app is named by its program's whole path; a relative path, an option or
    /// (on Windows) anything but a program is refused.
    #[test]
    fn only_whole_program_paths_are_taken() {
        let good = if cfg!(windows) {
            r"C:\Users\Ünï Name\AppData\Local\Programs\openLab\openLab.exe"
        } else {
            "/opt/openLab/openLab"
        };
        assert!(valid_program(good), "{good}");
        for bad in ["", "-a", "--args", "openLab.exe", r".\openLab.exe", "a\0b"] {
            assert!(!valid_program(bad), "{bad:?}");
        }
        if cfg!(windows) {
            assert!(!valid_program(r"C:\openLab\openLab.bat"));
            assert!(valid_app(good));
            assert!(!valid_app("dev.openlab.openLab"));
        }
    }

    #[test]
    fn only_plain_bundle_ids_are_taken() {
        assert!(valid_bundle_id("dev.openlab.openLab"));
        assert!(valid_bundle_id("a-b.c9"));
        for bad in [
            "",
            "-a",
            "--args",
            "a b",
            "a/b",
            "a;b",
            "é",
            &"a".repeat(256),
        ] {
            assert!(!valid_bundle_id(bad), "{bad:?}");
        }
    }

    /// A relaunch after a crash brings the app to the front (no `-g`: on macOS 14+ an app
    /// launched in the background stays behind other windows, and keyboard GO would go to
    /// another app). A running app is never relaunched (net::relaunch), so this cannot pull a
    /// slowly reconnecting one forward.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_relaunch_is_a_plain_open_that_fronts_the_app() {
        assert_eq!(
            imp::open_args("dev.openlab.openLab"),
            ["-b", "dev.openlab.openLab"]
        );
    }

    /// This process is named; pids no process can have are not, and never panic.
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn a_live_process_has_a_name_and_no_process_has_none() {
        let me = process_name(std::process::id()).expect("this process");
        assert!(!me.is_empty());
        if cfg!(windows) {
            // The program's file name, as the app's `hello` is compared with later.
            assert!(me.to_ascii_lowercase().ends_with(".exe"), "{me}");
        }
        // Windows process ids are multiples of 4: an odd one is no process.
        for none in [0, 99_999_999, u32::try_from(i32::MAX).unwrap(), u32::MAX] {
            assert_eq!(process_name(none), None, "{none}");
        }
    }

    /// No app has this id: `open` fails and says so, it does not hang or panic.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_unknown_app_is_an_error() {
        let _serial = crate::diag::run_marker::tests::serialize_spawn_and_lock_release();
        assert!(launch("dev.openlab.no-such-app-for-tests").is_err());
    }

    /// A program that is not there cannot be started: said, not a hang or a panic.
    #[cfg(windows)]
    #[test]
    fn a_missing_program_is_an_error() {
        let _serial = crate::diag::run_marker::tests::serialize_spawn_and_lock_release();
        let gone = std::env::temp_dir().join("openlab-no-such-app-for-tests.exe");
        let error = launch(gone.to_str().unwrap()).unwrap_err();
        assert!(error.contains("openlab-no-such-app-for-tests"), "{error}");
    }
}
