// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's own log file, `<app-support>/openLab/Logs/app.log`: what the app did about the engine
//! and what it could not do. The engine keeps the show log.

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// The file is started again, the old one kept once beside it, past this many bytes.
const MAX_BYTES: u64 = 1024 * 1024;

static LOG: OnceLock<Mutex<Option<Open>>> = OnceLock::new();

struct Open {
    path: PathBuf,
    file: File,
    bytes: u64,
}

/// Opens the log under `<app_support>/openLab/Logs`. Without it (or when it cannot be opened)
/// [`log`] does nothing: the app works without a log.
pub fn open(app_support: &Path) {
    let path = app_support.join("openLab").join("Logs").join("app.log");
    let opened = open_at(&path);
    let _ = LOG.set(Mutex::new(opened));
}

fn open_at(path: &Path) -> Option<Open> {
    fs::create_dir_all(path.parent()?).ok()?;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some(Open {
        path: path.to_owned(),
        file,
        bytes,
    })
}

/// Adds one line.
pub fn log(message: &str) {
    let Some(log) = LOG.get() else { return };
    let mut guard = log.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(open) = guard.as_mut() else { return };
    if open.bytes > MAX_BYTES {
        let _ = fs::rename(&open.path, open.path.with_extension("1.log"));
        let path = open.path.clone();
        *guard = open_at(&path);
    }
    let Some(open) = guard.as_mut() else { return };
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let line = format!("{ms} {message}\n");
    if open.file.write_all(line.as_bytes()).is_ok() {
        open.bytes = open
            .bytes
            .saturating_add(u64::try_from(line.len()).unwrap_or(0));
    }
}
