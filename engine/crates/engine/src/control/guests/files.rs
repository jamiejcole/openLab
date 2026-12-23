// SPDX-License-Identifier: GPL-3.0-or-later

//! Where the files a guest names really are. The path rule (core `collab`) reads names only; a
//! link in the show folder can lead out of it, which only the disk knows, and the control thread
//! never asks a disk. Each check runs on a thread of its own; a few at a time, the ones stuck on
//! a disk that does not answer included.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crossbeam_channel::Sender;
use openlab_core::{GuestId, MediaRef, PathStyle, real_path_inside};

use super::super::inbox::Inbox;
use super::GuestMail;

/// Checks running at once, stuck ones included; past it an edit that needs one is refused.
const MAX_CHECKS: usize = 4;

/// Whether every one of these files is a file that lies in the folder: [`files_inside`]; tests
/// inject a stand-in.
pub type FileCheck = Arc<dyn Fn(&Path, &[MediaRef]) -> bool + Send + Sync>;

/// Whether each of `files`, as a show in `folder` stores it, is an ordinary file whose real path
/// lies in `folder`. One that is missing is not, and the answer does not say which it was.
pub fn files_inside(folder: &Path, files: &[MediaRef]) -> bool {
    let Ok(root) = folder.canonicalize() else {
        return false;
    };
    let Some(root_text) = root.to_str() else {
        return false;
    };
    files.iter().all(|file| {
        // From the real folder, so that no link above it matters.
        let Ok(real) = root.join(file.as_str()).canonicalize() else {
            return false;
        };
        real.is_file()
            && real
                .to_str()
                .is_some_and(|real| real_path_inside(real, root_text, PathStyle::host()))
    })
}

struct Running(Arc<AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) struct Checks {
    check: FileCheck,
    running: Arc<AtomicUsize>,
}

impl Checks {
    pub(super) fn new(check: FileCheck) -> Self {
        Self {
            check,
            running: Arc::default(),
        }
    }

    /// Starts a check whose answer comes as [`GuestMail::Checked`]. `false`: too many run, or no
    /// thread could be started.
    pub(super) fn start(
        &self,
        guest: GuestId,
        ticket: u64,
        folder: PathBuf,
        files: Vec<MediaRef>,
        inbox: Sender<Inbox>,
    ) -> bool {
        let running = Running(Arc::clone(&self.running));
        if self.running.fetch_add(1, Ordering::AcqRel) >= MAX_CHECKS {
            return false;
        }
        let check = Arc::clone(&self.check);
        // Never joined: one stuck on a dead disk must not hang shutdown.
        std::thread::Builder::new()
            .name("openlab-guest-file".to_owned())
            .spawn(move || {
                let _running = running;
                let run = std::panic::AssertUnwindSafe(|| check(&folder, &files));
                let inside = std::panic::catch_unwind(run).unwrap_or(false);
                let _ = inbox.send(Inbox::Guest(GuestMail::Checked {
                    guest,
                    ticket,
                    inside,
                }));
            })
            .is_ok()
    }
}
