// SPDX-License-Identifier: GPL-3.0-or-later

//! The Help menu, as the Mac's: openLab has no help pages yet, the crash reports' folder shown
//! in Explorer, and the licence and third-party notices that are beside the program. The disk is
//! looked at off the window's thread: a stalled profile folder never holds GO.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use super::App;
use super::questions::{Kind, Question};
use crate::client::DocKey;
use crate::strings;

/// What a look at the disk has to say when there was nothing to show.
pub type Look = mpsc::Receiver<Option<(&'static str, &'static str)>>;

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
        self.look_off_thread(key, move || {
            if !folder.is_dir() {
                let title = strings::menu::CRASH_REPORTS;
                return Some((title, strings::NO_CRASH_REPORTS));
            }
            if let Err(error) = super::settings::reveal(&folder, true) {
                crate::applog::log(&format!("the crash reports could not be shown: {error}"));
            }
            None
        });
    }

    pub(super) fn show_licences(&mut self, key: Option<DocKey>) {
        self.look_off_thread(key, || {
            let program = std::env::current_exe().ok();
            let files = program
                .as_deref()
                .and_then(Path::parent)
                .and_then(licences_in);
            let Some(files) = files else {
                return Some((strings::menu::LICENCES, strings::NO_LICENCES));
            };
            for file in files {
                if let Err(error) = super::settings::open_in_its_app(&file) {
                    crate::applog::log(&format!("a licence could not be opened: {error}"));
                }
            }
            None
        });
    }

    fn look_off_thread(
        &mut self,
        key: Option<DocKey>,
        look: impl FnOnce() -> Option<(&'static str, &'static str)> + Send + 'static,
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
            Ok(_) => self.help_looks.push((key, hear)),
            Err(error) => crate::applog::log(&format!("a Help item failed: {error}")),
        }
    }

    /// Asks what the looks that are done found.
    pub(super) fn take_help_looks(&mut self) {
        for (key, look) in std::mem::take(&mut self.help_looks) {
            match look.try_recv() {
                Ok(Some((title, text))) => self.help_says(key, title, text),
                Err(mpsc::TryRecvError::Empty) => self.help_looks.push((key, look)),
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {}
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
