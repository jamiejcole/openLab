// SPDX-License-Identifier: GPL-3.0-or-later

//! Other processes as a test sees them, with the system's own tools.

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Ends process `pid` at once, with nothing of its own run first.
pub fn kill(pid: u32) {
    let pid = pid.to_string();
    let killed = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/F", "/PID", &pid])
            .stdout(Stdio::null())
            .status()
    } else {
        Command::new("kill").args(["-9", &pid]).status()
    };
    assert!(killed.unwrap().success());
}

/// Ends process `pid` as an abort of its own does. (A Rust program takes the first bad memory
/// access it is only told of for nothing.)
#[cfg(unix)]
pub fn abort(pid: u32) {
    let killed = Command::new("kill")
        .args(["-ABRT", &pid.to_string()])
        .status();
    assert!(killed.unwrap().success());
}

pub fn alive(pid: u32) -> bool {
    if cfg!(windows) {
        let only = format!("PID eq {pid}");
        let out = Command::new("tasklist")
            .args(["/NH", "/FO", "CSV", "/FI", &only])
            .output()
            .unwrap();
        // One quoted line for a process there, a sentence for none.
        return out.stdout.starts_with(b"\"");
    }
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The pid of a child of `parent` whose command is `name`, if there is one now.
pub fn child_named(parent: u32, name: &str) -> Option<u32> {
    let out = if cfg!(windows) {
        let which = format!(
            "(Get-CimInstance Win32_Process -Filter \"ParentProcessId={parent} AND Name='{name}.exe'\").ProcessId"
        );
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &which])
            .output()
    } else {
        Command::new("pgrep")
            .args(["-P", &parent.to_string(), name])
            .output()
    };
    String::from_utf8_lossy(&out.ok()?.stdout)
        .lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
}

/// A POSIX shell that runs a stand-in's script (on Windows the one that comes with Git).
pub fn shell() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "sh" } else { "/bin/sh" })
}
