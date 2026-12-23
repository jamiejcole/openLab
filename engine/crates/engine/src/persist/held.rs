// SPDX-License-Identifier: GPL-3.0-or-later

//! Which show files may not be opened, written, renamed or deleted right now, and why. The
//! control loop lists them; every thread that is about to do one of those asks here.

use std::path::{Path, PathBuf};

use super::lexical_key;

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
    /// [`super::file_key`] of `path`, where it was resolved already: nothing more is asked of
    /// its volume.
    key: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Holdings(Vec<Held>);

impl Holdings {
    pub fn add(&mut self, by: Holder, path: PathBuf, key: Option<String>) {
        self.0.push(Held { by, path, key });
    }

    /// Who holds the file at `path`. `key_of` says what names a file: [`lexical_key`] on the
    /// control thread, [`super::file_key`] where the disk may be read.
    pub fn holder(&self, path: &Path, key_of: fn(&Path) -> String) -> Option<Holder> {
        let spelled = lexical_key(path);
        let target = key_of(path);
        self.0
            .iter()
            .find(|held| match &held.key {
                Some(key) => *key == target || lexical_key(&held.path) == spelled,
                None => key_of(&held.path) == target,
            })
            .map(|held| held.by)
    }
}
