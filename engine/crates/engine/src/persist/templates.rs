// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace templates on disk: `<name>.openlab` in the Templates folder. A name is only ever
//! turned into a path after core's name check, so nothing here reaches outside the folder.
//! All of it touches the disk: never called on the control thread.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use openlab_core::{check_template_name, template_key};

use super::atomic::rename_no_replace;
use super::{PersistError, Stage, write_atomic_with};

const EXTENSION: &str = "openlab";
/// Folder entries looked at; a Templates folder holding more is not one openLab filled.
const MAX_FOLDER_ENTRIES: usize = 5000;

/// One entry of the folder that has a template's name. What it is has not been looked at.
#[derive(Debug, Clone)]
pub struct Template {
    pub name: String,
    pub path: PathBuf,
}

/// The entries with a template's name, by name; the flag: the folder holds more than were
/// looked at. A folder that is not there yet is empty.
pub fn list_templates(folder: &Path) -> io::Result<(Vec<Template>, bool)> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    let mut more = false;
    for (seen, entry) in entries.enumerate() {
        if seen == MAX_FOLDER_ENTRIES {
            more = true;
            break;
        }
        let path = entry?.path();
        let is_show = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION));
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Ok(name) = check_template_name(stem)
            && is_show
        {
            found.push(Template { name, path });
        }
    }
    found.sort_by_cached_key(|t| (template_key(&t.name), t.name.clone()));
    Ok((found, more))
}

/// The template `name` names: the one spelled so, else one differing only in case or form.
pub fn find_template(folder: &Path, name: &str) -> io::Result<Option<Template>> {
    let (mut all, _) = list_templates(folder)?;
    let key = template_key(name);
    let index = all
        .iter()
        .position(|t| t.name == name)
        .or_else(|| all.iter().position(|t| template_key(&t.name) == key));
    Ok(index.map(|i| all.swap_remove(i)))
}

/// Where a new template `name` (checked) goes.
fn path_of(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.{EXTENSION}"))
}

/// Writes `bytes` as template `name`: over `existing`, atomically, or as a new file that
/// replaces nothing. On error the folder's templates are as they were. `fault` fails the write
/// part way, as a full disk would (tests).
pub fn write_template(
    folder: &Path,
    name: &str,
    existing: Option<&Template>,
    bytes: &[u8],
    fault: bool,
) -> Result<(), PersistError> {
    let checkpoint = |_: Stage| {
        if fault {
            Err(io::Error::from(io::ErrorKind::StorageFull))
        } else {
            Ok(())
        }
    };
    if let Some(existing) = existing {
        return write_atomic_with(&existing.path, bytes, checkpoint);
    }
    // Written under a name no listing shows, then put in place only if nothing is there.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let path = path_of(folder, name);
    let new = folder.join(format!(
        ".{}-{}.new",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    write_atomic_with(&new, bytes, checkpoint)?;
    rename_no_replace(&new, &path).map_err(|e| {
        let _ = fs::remove_file(&new);
        PersistError::io("write", &path)(e)
    })
}

/// Renames `from` to `name` (checked), replacing nothing; the caller has ruled out another
/// template of that name.
pub fn rename_template(folder: &Path, from: &Template, name: &str) -> io::Result<()> {
    let to = path_of(folder, name);
    // A change of case only: the two names are one file on macOS and Windows. A link is renamed
    // itself (a hard link of it would name its target on macOS).
    let plain = fs::symlink_metadata(&from.path)?.is_file();
    if template_key(&from.name) == template_key(name) {
        fs::rename(&from.path, &to)
    } else if plain {
        rename_no_replace(&from.path, &to)
    } else if fs::symlink_metadata(&to).is_ok() {
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    } else {
        fs::rename(&from.path, &to)
    }
}
