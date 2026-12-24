// SPDX-License-Identifier: GPL-3.0-or-later

//! The show folder as guests may use it: where the files they name really are ([`files_inside`]),
//! and which there are to choose from ([`show_files`]). The path rule (core `collab`) reads names
//! only; a link in the folder can lead out of it, which only the disk knows, and the control
//! thread never asks a disk. Each look at it runs on a thread of its own; a few at a time, the
//! ones stuck on a disk that does not answer included.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use openlab_core::{
    GuestId, MAX_SHOW_FILES, MAX_SHOW_FILES_BYTES, MediaRef, PathStyle, ShowFileKind, ShowFiles,
    is_in_show_folder, normalize_nfc, real_path_inside,
};

use super::super::inbox::Inbox;
use super::GuestMail;

/// Checks running at once, stuck ones included; past it an edit that needs one is refused.
const MAX_CHECKS: usize = 4;
/// Lists being made at once, stuck ones included; apart from the checks, so that no list keeps an
/// edit out.
const MAX_LISTS: usize = 4;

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
        real.is_file() && within(&real, root_text)
    })
}

/// How far one search for files goes. Past any of these the list is what was found until then,
/// and says that it was cut.
#[derive(Clone, Copy, Debug)]
pub struct ListLimits {
    /// Folders below the show folder that are entered.
    pub depth: usize,
    /// Files and folders looked at, of any kind.
    pub entries: usize,
    pub time: Duration,
}

impl Default for ListLimits {
    fn default() -> Self {
        Self {
            depth: 16,
            entries: 100_000,
            time: Duration::from_secs(5),
        }
    }
}

/// The files in `folder` and its subfolders that a cue of `kind` plays; `None`: the folder cannot
/// be read, or `stop` was set. Names only: no file is opened, and no link of any kind is followed
/// or named. Folders are read level by level, so what a cut leaves out is what lies deepest.
/// Hidden files and what no guest may name are left out.
pub fn show_files(
    folder: &Path,
    kind: ShowFileKind,
    limits: ListLimits,
    stop: &AtomicBool,
) -> Option<ShowFiles> {
    let began = Instant::now();
    let root = folder.canonicalize().ok()?;
    let root_text = root.to_str()?;
    let mut list = ShowFiles::default();
    let (mut seen, mut bytes) = (0usize, 0usize);
    let mut folders = VecDeque::from([(root.clone(), String::new(), 0usize)]);
    'search: while let Some((dir, inside, depth)) = folders.pop_front() {
        // Where it is now: it may have become a link since it was seen.
        if depth > 0 && !(dir.canonicalize().ok()).is_some_and(|d| within(&d, root_text)) {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if depth == 0 => return None,
            Err(_) => continue,
        };
        for entry in entries.map_while(Result::ok) {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            seen += 1;
            if seen > limits.entries || began.elapsed() >= limits.time {
                list.cut = true;
                break 'search;
            }
            // A link is neither a file nor a folder here, a Windows junction included.
            let (Ok(is), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            if is_hidden(&name, attributes(&entry)) {
                continue;
            }
            let path = spelled(&root, format!("{inside}{name}"));
            if !is_in_show_folder(&path) {
                continue;
            }
            if is.is_dir() {
                if depth < limits.depth {
                    folders.push_back((entry.path(), format!("{path}/"), depth + 1));
                } else {
                    list.cut = true;
                }
            } else if is.is_file() && kind.takes(&name) {
                bytes = bytes.saturating_add(path.len());
                if list.files.len() >= MAX_SHOW_FILES || bytes > MAX_SHOW_FILES_BYTES {
                    list.cut = true;
                    break 'search;
                }
                list.files.push(path);
            }
        }
    }
    list.files.sort_unstable();
    Some(list)
}

/// The name in the show folder `root` a file or folder found there as `found` is told by, which
/// has to open that very one: composed, as shows are written, where the disk takes that name for
/// it (a Mac's does), else as it is stored. Another file can have the composed name.
fn spelled(root: &Path, found: String) -> String {
    let composed = normalize_nfc(&found);
    let real = |name: &str| root.join(name).canonicalize().ok();
    let same = || real(&composed).is_some_and(|one| Some(one) == real(&found));
    if composed == found || same() {
        composed
    } else {
        found
    }
}

/// Whether a file is hidden: by a dot before its name, or by Windows' attribute for it or for
/// the system's own files.
fn is_hidden(name: &str, attributes: u32) -> bool {
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    name.starts_with('.') || attributes & (HIDDEN | SYSTEM) != 0
}

/// Windows' attributes of a file, which came with its name: the disk is not asked again.
#[cfg(windows)]
fn attributes(entry: &fs::DirEntry) -> u32 {
    use std::os::windows::fs::MetadataExt as _;
    entry.metadata().map_or(0, |m| m.file_attributes())
}

#[cfg(not(windows))]
fn attributes(_: &fs::DirEntry) -> u32 {
    0
}

fn within(real: &Path, root: &str) -> bool {
    (real.to_str()).is_some_and(|real| real_path_inside(real, root, PathStyle::host()))
}

/// [`show_files`]; tests inject a stand-in. The flag is set when nobody waits for the list any
/// more.
pub type FileList =
    Arc<dyn Fn(&Path, ShowFileKind, &AtomicBool) -> Option<ShowFiles> + Send + Sync>;

struct Running(Arc<AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Threads that look at a disk, at most so many at once.
struct Lookers {
    running: Arc<AtomicUsize>,
    most: usize,
}

impl Lookers {
    fn new(most: usize) -> Self {
        Self {
            running: Arc::default(),
            most,
        }
    }

    /// Runs `look` on a thread of its own, and tells `inbox` what it found. `false`: too many
    /// run, or no thread could be started.
    fn start<T>(
        &self,
        inbox: Sender<Inbox>,
        look: impl FnOnce() -> Option<T> + Send + 'static,
        tell: impl FnOnce(Option<T>) -> GuestMail + Send + 'static,
    ) -> bool {
        let running = Running(Arc::clone(&self.running));
        if self.running.fetch_add(1, Ordering::AcqRel) >= self.most {
            return false;
        }
        // Never joined: one stuck on a dead disk must not hang shutdown.
        std::thread::Builder::new()
            .name("openlab-guest-file".to_owned())
            .spawn(move || {
                let _running = running;
                let look = std::panic::AssertUnwindSafe(look);
                let found = std::panic::catch_unwind(look).unwrap_or(None);
                let _ = inbox.send(Inbox::Guest(tell(found)));
            })
            .is_ok()
    }
}

pub(super) struct Checks {
    check: FileCheck,
    list: FileList,
    checks: Lookers,
    lists: Lookers,
}

impl Checks {
    pub(super) fn new(check: FileCheck, list: FileList) -> Self {
        Self {
            check,
            list,
            checks: Lookers::new(MAX_CHECKS),
            lists: Lookers::new(MAX_LISTS),
        }
    }

    /// Starts a check whose answer comes as [`GuestMail::Checked`]; `false`: it could not.
    pub(super) fn start(
        &self,
        guest: GuestId,
        ticket: u64,
        folder: PathBuf,
        files: Vec<MediaRef>,
        inbox: Sender<Inbox>,
    ) -> bool {
        let check = Arc::clone(&self.check);
        let look = move || Some(check(&folder, &files));
        self.checks
            .start(inbox, look, move |inside| GuestMail::Checked {
                guest,
                ticket,
                inside: inside.unwrap_or(false),
            })
    }

    /// Starts a list, which comes as [`GuestMail::Listed`]; `false`: it could not. `stop`: nobody
    /// waits for it any more.
    pub(super) fn start_list(
        &self,
        (guest, ticket): (GuestId, u64),
        folder: PathBuf,
        kind: ShowFileKind,
        stop: Arc<AtomicBool>,
        inbox: Sender<Inbox>,
    ) -> bool {
        let list = Arc::clone(&self.list);
        let look = move || list(&folder, kind, &stop);
        self.lists
            .start(inbox, look, move |files| GuestMail::Listed {
                guest,
                ticket,
                files,
            })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn folder(files: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for file in files {
            let path = root.path().join("show").join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"").unwrap();
        }
        root
    }

    fn list(root: &Path, limits: ListLimits) -> Option<ShowFiles> {
        let stop = AtomicBool::new(false);
        show_files(&root.join("show"), ShowFileKind::Audio, limits, &stop)
    }

    #[test]
    fn the_files_of_the_show_folder_are_listed_and_nothing_a_link_leads_to() {
        let root = folder(&[
            "a.wav",
            "Sound/Act 1/b.AIFF",
            "Sound/clip.mov",
            "show.openlab",
            "._a.wav",
            ".Trash/c.wav",
        ]);
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.wav"), b"").unwrap();
        let show = root.path().join("show");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&outside, show.join("linked")).unwrap();
            symlink(outside.join("secret.wav"), show.join("file.wav")).unwrap();
            // No name a guest may send back, so none to offer it.
            fs::write(show.join("x:y.wav"), b"").unwrap();
        }
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([show.join("linked"), outside])
                .status();
            assert!(made.unwrap().success(), "a junction needs no rights");
        }
        let found = list(root.path(), ListLimits::default()).unwrap();
        assert_eq!(found.files, ["Sound/Act 1/b.AIFF", "a.wav"]);
        assert!(!found.cut);
        // The show folder itself may be reached by a link.
        #[cfg(unix)]
        {
            let link = root.path().join("shortcut");
            std::os::unix::fs::symlink(&show, &link).unwrap();
            let stop = AtomicBool::new(false);
            let limits = ListLimits::default();
            let same = show_files(&link, ShowFileKind::Audio, limits, &stop);
            assert_eq!(same, Some(found));
        }
    }

    /// A file is listed by a name that opens it and no other: composed where the disk takes that
    /// for the same file, else as it is stored, also when another file has the composed name.
    #[test]
    fn every_name_listed_opens_the_very_file_it_was_listed_for() {
        let (composed, decomposed) = ("Caf\u{e9}", "Cafe\u{301}");
        for names in [vec![composed], vec![decomposed], vec![composed, decomposed]] {
            // A Mac's disk holds one file for both names.
            if cfg!(target_os = "macos") && names.len() > 1 {
                continue;
            }
            let root = folder(&["a.wav"]);
            let show = root.path().join("show");
            fs::remove_file(show.join("a.wav")).unwrap();
            for name in &names {
                fs::create_dir(show.join(name)).unwrap();
                fs::write(show.join(format!("{name}.wav")), name).unwrap();
                fs::write(show.join(format!("{name}/{name}.wav")), name).unwrap();
            }
            let found = list(root.path(), ListLimits::default()).unwrap().files;
            assert_eq!(found.len(), 2 * names.len());
            let mut opened: Vec<String> = (found.iter())
                .map(|file| fs::read_to_string(show.join(file)).unwrap())
                .collect();
            opened.sort();
            let mut all: Vec<&str> = names.iter().flat_map(|n| [*n, *n]).collect();
            all.sort_unstable();
            assert_eq!(opened, all, "{found:?}");
        }
    }

    #[test]
    fn hidden_files_are_known_by_a_dot_or_by_windows_attributes() {
        // Archive, read only, hidden, system; the recycle bin is both of the last.
        for (name, attributes, hidden) in [
            ("a.wav", 0x20, false),
            ("a.wav", 0x21, false),
            ("a.wav", 0x22, true),
            ("a.wav", 0x24, true),
            ("$RECYCLE.BIN", 0x16, true),
            (".a.wav", 0x20, true),
        ] {
            assert_eq!(is_hidden(name, attributes), hidden, "{name} {attributes:x}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_file_or_folder_with_the_hidden_attribute_is_not_listed() {
        let root = folder(&["a.wav", "b.wav", "in/c.wav"]);
        let show = root.path().join("show");
        for name in ["b.wav", "in"] {
            let set = std::process::Command::new("attrib")
                .arg("+h")
                .arg(show.join(name))
                .status();
            assert!(set.unwrap().success());
        }
        let found = list(root.path(), ListLimits::default()).unwrap();
        assert_eq!(found.files, ["a.wav"]);
    }

    #[test]
    fn a_list_ends_at_its_limits_and_says_so_and_a_folder_that_is_gone_has_none() {
        let root = folder(&["a.wav", "in/b.wav", "in/deep/c.wav"]);
        let limits = |depth, entries| ListLimits {
            depth,
            entries,
            time: Duration::from_secs(3600),
        };
        let cut = |found: Option<ShowFiles>| found.map(|l| (l.files.len(), l.cut));
        assert_eq!(cut(list(root.path(), limits(2, 5))), Some((3, false)));
        assert_eq!(cut(list(root.path(), limits(1, 5))), Some((2, true)));
        assert_eq!(cut(list(root.path(), limits(2, 4))), Some((2, true)));
        let late = ListLimits {
            time: Duration::ZERO,
            ..limits(2, 5)
        };
        assert_eq!(cut(list(root.path(), late)), Some((0, true)));
        let stop = AtomicBool::new(true);
        let show = root.path().join("show");
        let kind = ShowFileKind::Audio;
        assert_eq!(show_files(&show, kind, limits(2, 5), &stop), None);
        fs::remove_dir_all(&show).unwrap();
        assert_eq!(list(root.path(), limits(2, 5)), None);
    }
}
