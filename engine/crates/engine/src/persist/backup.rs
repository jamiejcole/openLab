// SPDX-License-Identifier: GPL-3.0-or-later

//! Timestamped backups beside the show file (NFR-06): `<name> backups` next to `<name>.openlab`,
//! made before a save replaces the file and at each autosave, thinned by rotation.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use openlab_core::{
    MAX_SHOW_FILE_BYTES, Workspace, backup_file_name, parse_backup_name, save_show,
    select_backups_to_rotate,
};

use super::PersistError;
use super::atomic::{split_tmp_name, write_new};
use super::files::{read_bytes, regular_file_or_absent};

#[derive(Debug, Default)]
pub(crate) struct Rotation {
    /// Old backups removed.
    pub deleted: usize,
    /// Old backups that could not be removed; they are retried on the next backup.
    pub delete_failures: Vec<String>,
}

/// The folder a show file's backups go in: `<name> backups` beside it, where `<name>` is the
/// file's name without its extension. `None` for a path with no folder or file name to build it
/// from.
pub fn backups_dir(show_path: &Path) -> Option<PathBuf> {
    let stem = show_path.file_stem()?;
    let mut name = OsString::from(stem);
    name.push(" backups");
    Some(show_path.parent()?.join(name))
}

/// Writes `bytes` as a new backup of `show_path`, named for `now_ms`. No backup ever replaces
/// another: two in the same millisecond get consecutive names (all 1000 taken is a failed
/// backup, which the caller reports and goes on without). Rotation is separate: see [`rotate`].
fn write_backup(show_path: &Path, bytes: &[u8], now_ms: i64) -> Result<PathBuf, PersistError> {
    let dir = backups_dir(show_path).ok_or_else(|| PersistError::Io {
        op: "name the backups folder of",
        path: show_path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"),
    })?;
    fs::create_dir_all(&dir).map_err(PersistError::io("create", &dir))?;
    let names = (0..1000).map(|n| dir.join(backup_file_name(now_ms.saturating_add(n))));
    write_new(names, bytes)
}

/// Copies the current contents of `show_path` into its backups folder, named for `now_ms`: the
/// backup before a save. `None` when the show file does not exist yet (nothing to protect). A
/// show file that cannot be read is an error.
pub fn backup_existing(show_path: &Path, now_ms: i64) -> Result<Option<PathBuf>, PersistError> {
    // Checked before opening: opening a FIFO for reading blocks for ever, and the document
    // worker would stop saving for the rest of the show.
    if !regular_file_or_absent(show_path)? {
        return Ok(None);
    }
    let bytes = match read_bytes(show_path, MAX_SHOW_FILE_BYTES) {
        Ok(bytes) => bytes,
        Err(PersistError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    write_backup(show_path, &bytes, now_ms).map(Some)
}

/// Writes `workspace` as it is now into the backups folder of `show_path`: the backup an
/// autosave makes. Like a save it serialises and checks the text loads back, so a workspace
/// that would not load is never written.
pub fn backup_workspace(
    show_path: &Path,
    workspace: &Workspace,
    now_ms: i64,
) -> Result<PathBuf, PersistError> {
    let text = save_show(workspace)?;
    write_backup(show_path, text.as_bytes(), now_ms)
}

/// Thins the backups of `show_path` as of `now_ms` ([`select_backups_to_rotate`]: one per minute,
/// and with `by_age`, the workspace's rotation) and removes the temp files a crash left behind. "Newest" is the time in the file name, never the file's
/// modification time, which a clock step backwards would turn upside down. A temp file goes
/// when its backup name is not newer than the newest finished backup: one for a later time may
/// be another instance's write in progress. Files in the folder that are neither are left
/// alone. Never fails: what could not be removed is reported.
pub(crate) fn rotate(show_path: &Path, now_ms: i64, by_age: bool) -> Rotation {
    let mut outcome = Rotation::default();
    let Some(dir) = backups_dir(show_path) else {
        return outcome;
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return outcome;
    };
    // Non-UTF-8 names cannot be ours.
    let names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    let newest = names.iter().filter_map(|n| parse_backup_name(n)).max();
    let mut doomed = select_backups_to_rotate(&names, now_ms, by_age);
    if let Some(newest) = newest {
        doomed.extend(
            names
                .iter()
                .filter(|name| {
                    split_tmp_name(name)
                        .and_then(|(base, _)| parse_backup_name(base))
                        .is_some_and(|ms| ms <= newest)
                })
                .cloned(),
        );
    }
    for name in doomed {
        match fs::remove_file(dir.join(&name)) {
            Ok(()) => outcome.deleted += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => outcome.delete_failures.push(format!("{name}: {e}")),
        }
    }
    outcome
}
