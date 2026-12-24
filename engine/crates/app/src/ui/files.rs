// SPDX-License-Identifier: GPL-3.0-or-later

//! The system's file dialogs. They run beside the window, so it goes on drawing and the engine's
//! messages go on coming in.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use crate::session::Waker;
use crate::strings;

/// The file type's extension, without the dot.
pub const EXTENSION: &str = "openlab";

/// The pictures a stage's mask can be.
const STILL_IMAGES: [&str; 5] = ["png", "jpg", "jpeg", "tif", "tiff"];

#[derive(Clone, Debug, PartialEq)]
pub enum Wanted {
    Workspace,
    SaveAs {
        name: String,
        folder: Option<PathBuf>,
    },
    Media {
        video: bool,
    },
    /// A workspace settings file: to write, with its name, or to read.
    Settings {
        save: Option<String>,
    },
    /// A QLab 5 workspace file.
    Qlab,
    /// A folder.
    Folder,
    /// A picture that does not move.
    StillImage,
    /// A PNG image to write, with its name.
    Png {
        name: String,
    },
    /// A plain text file to write, with its name.
    Text {
        name: String,
    },
}

/// Shows a dialog and sends what was chosen: nothing when it was cancelled.
pub type Picker = Box<dyn Fn(Wanted, Waker) -> mpsc::Receiver<Option<PathBuf>>>;

pub fn system() -> Picker {
    Box::new(|wanted, wake| {
        let (send, receive) = mpsc::channel();
        let work = move || {
            let chosen = ask(&wanted);
            let _ = send.send(chosen);
            wake();
        };
        // macOS shows dialogs on the main thread only; there this app is for development.
        if cfg!(target_os = "macos") {
            work();
        } else {
            // A failed spawn drops the sender: the dialog counts as cancelled.
            let _ = std::thread::Builder::new()
                .name("file dialog".into())
                .spawn(work);
        }
        receive
    })
}

fn ask(wanted: &Wanted) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new();
    match wanted {
        Wanted::Workspace => dialog
            .add_filter(strings::FILES_WORKSPACE, &[EXTENSION])
            .pick_file(),
        Wanted::SaveAs { name, folder } => {
            let mut dialog = dialog
                .add_filter(strings::FILES_WORKSPACE, &[EXTENSION])
                .set_file_name(format!("{name}.{EXTENSION}"));
            if let Some(folder) = folder {
                dialog = dialog.set_directory(folder);
            }
            dialog.save_file().map(with_extension)
        }
        Wanted::Media { video } => {
            let (name, extensions) = if *video {
                (strings::FILES_VIDEO, crate::cues::VIDEO_FILES)
            } else {
                (strings::FILES_AUDIO, crate::cues::AUDIO_FILES)
            };
            dialog
                .add_filter(name, &extensions)
                .add_filter(strings::FILES_ALL, &["*"])
                .pick_file()
        }
        Wanted::Settings { save: Some(name) } => dialog
            .add_filter(
                strings::settings::FILES_SETTINGS,
                &[super::settings::transfer::EXTENSION],
            )
            .set_file_name(name)
            .save_file()
            .map(|path| ending_in(path, super::settings::transfer::EXTENSION)),
        Wanted::Settings { save: None } => dialog
            .add_filter(
                strings::settings::FILES_SETTINGS,
                &[super::settings::transfer::EXTENSION],
            )
            .pick_file(),
        Wanted::Qlab => dialog
            .add_filter(strings::settings::FILES_QLAB, &["qlab5"])
            .pick_file(),
        Wanted::Folder => dialog.pick_folder(),
        Wanted::StillImage => dialog
            .add_filter(strings::FILES_IMAGES, &STILL_IMAGES)
            .pick_file(),
        Wanted::Png { name } => dialog
            .add_filter(strings::FILES_IMAGES, &["png"])
            .set_file_name(name)
            .save_file(),
        Wanted::Text { name } => dialog
            .add_filter(strings::FILES_TEXT, &["txt"])
            .set_file_name(name)
            .save_file(),
    }
}

/// A name typed without the extension gets it, whatever dots it has.
pub fn with_extension(path: PathBuf) -> PathBuf {
    ending_in(path, EXTENSION)
}

fn ending_in(path: PathBuf, extension: &str) -> PathBuf {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
    {
        return path;
    }
    let mut name = path.into_os_string();
    name.push(".");
    name.push(extension);
    name.into()
}

/// Has `write` write a file beside `path` and then puts it in its place, so one that fails leaves
/// no half file, and what was there as it was.
pub fn write_whole(
    path: &Path,
    write: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    let part = PathBuf::from(name);
    let written = write(&part).and_then(|()| std::fs::rename(&part, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Whether two paths lead to one file: spelled alike but for case and Unicode form, or through a
/// link, a mapped drive or another name of a folder. It looks at the disk.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let key = |path: &Path| openlab_core::template_key(&path.to_string_lossy());
    key(a) == key(b) || one_file(a, b)
}

#[cfg(unix)]
fn one_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let place = |path: &Path| path.metadata().ok().map(|m| (m.dev(), m.ino()));
    place(a).is_some_and(|a| Some(a) == place(b))
}

#[cfg(not(unix))]
fn one_file(a: &Path, b: &Path) -> bool {
    let place = |path: &Path| path.canonicalize().ok();
    place(a).is_some_and(|a| Some(a) == place(b))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A disk that fills up part way leaves what was there, and nothing beside it.
    #[test]
    fn a_full_disk_leaves_the_old_file_whole_and_no_half_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Copy.openlab");
        std::fs::write(&file, "old").unwrap();
        let full = write_whole(&file, |part| {
            std::fs::write(part, "ha")?;
            Err(std::io::ErrorKind::StorageFull.into())
        });
        assert_eq!(full.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
