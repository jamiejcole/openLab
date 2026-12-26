// SPDX-License-Identifier: GPL-3.0-or-later

//! The Help menu, as the Mac's: openLab has no help pages yet, the crash reports' folder shown
//! in Explorer, and the licence and third-party notices that are beside the program. The disk is
//! looked at off the window's thread: a stalled profile folder never holds GO. File > Show
//! Workspace in Explorer is here too, which looks for its file in the same way.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use super::App;
use super::questions::{Kind, Question};
use crate::client::DocKey;
use crate::{recent_check, strings};

/// What a look at the disk found.
enum Found {
    /// What was asked for is shown already.
    Shown,
    /// A file to show in the file browser.
    File(String),
    /// Nothing to show: a title, and why.
    Nothing(&'static str, String),
}

/// A look at the disk under way.
pub struct Look {
    /// The window it was asked in.
    of: Option<DocKey>,
    hear: mpsc::Receiver<Found>,
    /// When it is given up, by the app's clock, and what is then said of the disk.
    gives_up: Option<(f64, &'static str, String)>,
}

/// The files the packages put beside the program.
const LICENCES: [&str; 2] = ["LICENSE.txt", "THIRD-PARTY-NOTICES.txt"];

/// Both licence files of `folder`; `None` where either is not there.
fn licences_in(folder: &Path) -> Option<[PathBuf; 2]> {
    let files = LICENCES.map(|name| folder.join(name));
    files.iter().all(|f| f.is_file()).then_some(files)
}

impl App {
    pub(super) fn help_says(&mut self, key: Option<DocKey>, title: &'static str, text: &str) {
        let question = Question::new(Kind::Problem {
            title,
            text: text.to_owned(),
        });
        self.questions.push_back((key, question));
    }

    pub(super) fn show_crash_reports(&mut self, key: Option<DocKey>) {
        let folder = self.client.app_support().join("openLab").join("Crashes");
        self.look_off_thread(key, None, move || {
            if !folder.is_dir() {
                let title = strings::menu::CRASH_REPORTS;
                return Found::Nothing(title, strings::NO_CRASH_REPORTS.to_owned());
            }
            if let Err(error) = super::settings::reveal(&folder, true) {
                crate::applog::log(&format!("the crash reports could not be shown: {error}"));
            }
            Found::Shown
        });
    }

    /// Shows the workspace's file in the file browser, or says that it is gone or that its disk
    /// does not answer.
    pub(super) fn show_workspace(&mut self, key: DocKey) {
        let doc = self.doc(key).filter(|d| !d.is_remote());
        let Some(path) = doc.and_then(|d| d.store.document.path.clone()) else {
            return;
        };
        let title = strings::menu::SHOW_WORKSPACE;
        let name = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned();
        let slow = strings::show_file_unreachable(&name);
        let gives_up = (self.now() + recent_check::WAIT, title, slow);
        let exists = self.recent_check.looks();
        self.look_off_thread(Some(key), Some(gives_up), move || {
            if exists(Path::new(&path)) {
                Found::File(path)
            } else {
                Found::Nothing(title, strings::show_file_missing(&name))
            }
        });
    }

    pub(super) fn show_licences(&mut self, key: Option<DocKey>) {
        self.look_off_thread(key, None, || {
            let program = std::env::current_exe().ok();
            let files = program
                .as_deref()
                .and_then(Path::parent)
                .and_then(licences_in);
            let Some(files) = files else {
                let title = strings::menu::LICENCES;
                return Found::Nothing(title, strings::NO_LICENCES.to_owned());
            };
            for file in files {
                if let Err(error) = super::settings::open_in_its_app(&file) {
                    crate::applog::log(&format!("a licence could not be opened: {error}"));
                }
            }
            Found::Shown
        });
    }

    fn look_off_thread(
        &mut self,
        key: Option<DocKey>,
        gives_up: Option<(f64, &'static str, String)>,
        look: impl FnOnce() -> Found + Send + 'static,
    ) {
        let (said, hear) = mpsc::channel();
        let wake = self.wake.clone();
        let spawned = std::thread::Builder::new()
            .name("help".to_owned())
            .spawn(move || {
                let _ = said.send(look());
                wake();
            });
        match spawned {
            Ok(_) => self.help_looks.push(Look {
                of: key,
                hear,
                gives_up,
            }),
            Err(error) => crate::applog::log(&format!("a Help item failed: {error}")),
        }
    }

    /// Asks what the looks that are done found.
    pub(super) fn take_help_looks(&mut self, ctx: &eframe::egui::Context) {
        let now = self.now();
        for look in std::mem::take(&mut self.help_looks) {
            match (look.hear.try_recv(), &look.gives_up) {
                (Ok(Found::Nothing(title, text)), _) => self.help_says(look.of, title, &text),
                (Ok(Found::File(path)), _) => (self.reveal_file)(path),
                (Err(mpsc::TryRecvError::Empty), Some((at, title, text))) if now >= *at => {
                    self.help_says(look.of, title, text);
                }
                (Err(mpsc::TryRecvError::Empty), gives_up) => {
                    if let Some((at, ..)) = gives_up {
                        let left = std::time::Duration::try_from_secs_f64(at - now);
                        ctx.request_repaint_after(left.unwrap_or_default());
                    }
                    self.help_looks.push(look);
                }
                (Ok(Found::Shown) | Err(mpsc::TryRecvError::Disconnected), _) => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_licences_open_only_when_both_are_beside_the_program() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(licences_in(dir.path()), None);
        std::fs::write(dir.path().join(LICENCES[0]), "a").unwrap();
        assert_eq!(licences_in(dir.path()), None);
        std::fs::write(dir.path().join(LICENCES[1]), "b").unwrap();
        assert!(licences_in(dir.path()).is_some());
    }
}
