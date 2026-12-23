// SPDX-License-Identifier: GPL-3.0-or-later

//! Which show files may not be opened, written, renamed or deleted right now, and why. The
//! control loop lists them; every request that is about to do one of those asks here.
//!
//! Asking never touches a disk. A holder's file is resolved by the holder's own thread, on
//! its own volume, and the asker resolves only the file it is about to touch: nobody waits
//! for a volume it does not use.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::lexical_key;

/// [`super::file_key`] of a held file, filled in by its holder's thread. Empty until then,
/// and the file is then known by its spelling alone.
pub type Key = Arc<OnceLock<String>>;

/// Who holds a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    Open,
    Saving,
    /// A workspace closed while its save was still being written.
    ClosedSaving,
    Opening,
    TemplateChange,
}

impl Holder {
    /// What to say after the file's path.
    pub fn why(self) -> &'static str {
        match self {
            Self::Open => "is open already",
            Self::Saving => "is being saved",
            Self::ClosedSaving => "is still being saved for a closed workspace",
            Self::Opening => "is being opened",
            Self::TemplateChange => "is a template being changed",
        }
    }
}

#[derive(Clone, Debug)]
struct Held {
    by: Holder,
    path: PathBuf,
    key: Key,
}

#[derive(Clone, Debug, Default)]
pub struct Holdings(Vec<Held>);

impl Holdings {
    pub fn add(&mut self, by: Holder, path: PathBuf, key: Key) {
        self.0.push(Held { by, path, key });
    }

    pub fn without(mut self, by: Holder) -> Self {
        self.0.retain(|held| held.by != by);
        self
    }

    /// Whether a save or an open under way has yet to say which file it is at: a change that
    /// must not cross it waits.
    pub fn unresolved(&self) -> bool {
        self.0.iter().any(|held| {
            matches!(
                held.by,
                Holder::Saving | Holder::ClosedSaving | Holder::Opening
            ) && held.key.get().is_none()
        })
    }

    /// Who holds the file at `path`, which `key` names: its [`super::file_key`] where the
    /// disk may be read, its [`lexical_key`] on the control thread.
    pub fn holder(&self, path: &Path, key: &str) -> Option<Holder> {
        let spelled = lexical_key(path);
        self.0
            .iter()
            .find(|held| {
                lexical_key(&held.path) == spelled || held.key.get().is_some_and(|k| k == key)
            })
            .map(|held| held.by)
    }
}
