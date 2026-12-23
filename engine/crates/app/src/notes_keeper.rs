// SPDX-License-Identifier: GPL-3.0-or-later

//! Typed notes that cannot be stored are added in full to one text file, so that they outlive the
//! notice about them, a quit and Show Mode. They can be private: the log is never given them.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "unsaved-notes.txt";

/// Adds `text` under a line saying when and why. The file; none when it could not be written.
pub fn keep(app_support: &Path, text: &str, reason: &str) -> Option<PathBuf> {
    let path = app_support.join("openLab").join(FILE);
    match add(&path, text, reason) {
        Ok(()) => Some(path),
        Err(why) => {
            crate::applog::log(&format!("could not keep unsaved notes: {why}"));
            None
        }
    }
}

fn add(path: &Path, text: &str, reason: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let when = openlab_core::backup_file_name(ms);
    let when = when.strip_suffix(".openlab").unwrap_or(&when);
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let entry = format!("--- {when} UTC: {reason}\n{text}\n\n");
    options.open(path)?.write_all(entry.as_bytes())
}
