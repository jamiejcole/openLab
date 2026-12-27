// SPDX-License-Identifier: GPL-3.0-or-later

//! What a drop of files and folders holds: the files openLab plays, those in the folders among
//! them, in the order the file manager lists them. Only names are read, no file is opened. A
//! folder on a disk or share that has stopped answering can hold this for as long as the mount
//! lasts, so it runs on a thread of its own ([`Reader`]).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use openlab_core::{file_name_order, is_hidden_file};

use crate::applog;
use crate::cues::file_kind;
use crate::session::Waker;

/// The most cues one drop makes, of files dropped loose too.
pub const MAX_DROPPED: usize = 500;

/// Drops being read at once, those stuck on a disk that does not answer included.
const MAX_READING: usize = 4;

/// How far the folders of one drop are read. Past any of these what was found until then is
/// taken, and [`Dropped::cut`] says that there is more.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Folders below the one dropped that are entered.
    pub depth: usize,
    /// Files and folders looked at, of any kind.
    pub entries: usize,
    pub files: usize,
    pub time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            depth: 16,
            entries: 100_000,
            files: MAX_DROPPED,
            time: Duration::from_secs(20),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    /// The files to make cues of, in order.
    pub files: Vec<PathBuf>,
    /// Those openLab does not play, and links. Hidden files are not told of.
    pub left_out: usize,
    /// Those it plays past the most a drop takes.
    pub over: usize,
    /// Not everything in the folders was looked at.
    pub cut: bool,
}

impl Dropped {
    /// What the names alone say of `files`, in the order they were dropped.
    pub fn by_names(files: &[PathBuf], most: usize) -> Self {
        let mut dropped = Self::default();
        for file in files {
            dropped.take(file.clone(), most);
        }
        dropped
    }

    fn take(&mut self, file: PathBuf, most: usize) {
        if file_kind(&file).is_none() {
            self.left_out += 1;
        } else if self.files.len() >= most {
            self.over += 1;
        } else {
            self.files.push(file);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Folder,
    Link,
}

/// Reads a drop. `folders` is told the files dropped beside them once folders are among it, before
/// they are read. `None`: `stop` was set.
///
/// Loose files alone keep the order they came in. With a folder among them the whole is one run
/// by name, a folder's files together at its place, as an open folder in the file manager.
pub fn read(
    paths: &[PathBuf],
    limits: Limits,
    stop: &AtomicBool,
    folders: impl FnOnce(Vec<PathBuf>),
) -> Option<Dropped> {
    let mut all: Vec<(PathBuf, Kind)> = paths.iter().map(|p| (p.clone(), kind_of(p))).collect();
    if all.iter().all(|(_, kind)| *kind == Kind::File) {
        return Some(Dropped::by_names(paths, limits.files));
    }
    let loose = all.iter().filter(|(_, kind)| *kind == Kind::File);
    folders(loose.map(|(path, _)| path.clone()).collect());
    let mut walk = Walk {
        limits,
        stop,
        began: Instant::now(),
        entries: 0,
        ended: false,
        dropped: Dropped::default(),
    };
    sort(&mut all);
    for (path, kind) in all {
        walk.take(path, kind, 0);
    }
    (!stop.load(Ordering::Acquire)).then_some(walk.dropped)
}

/// What was dropped itself. A link to a file is taken as the file, as it always was; one to a
/// folder is not followed. What cannot be looked at is a file: the engine says what is wrong.
fn kind_of(path: &Path) -> Kind {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Kind::Folder,
        Ok(meta) if meta.file_type().is_symlink() && path.is_dir() => Kind::Link,
        _ => Kind::File,
    }
}

fn sort(all: &mut [(PathBuf, Kind)]) {
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    all.sort_by_cached_key(|(path, _)| ByName(name(path), path.clone()));
}

/// A place in the order of names; the same name in two folders goes by its path.
#[derive(PartialEq, Eq)]
struct ByName(String, PathBuf);

impl Ord for ByName {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        file_name_order(&self.0, &other.0).then_with(|| self.1.cmp(&other.1))
    }
}

impl PartialOrd for ByName {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

struct Walk<'a> {
    limits: Limits,
    stop: &'a AtomicBool,
    began: Instant,
    entries: usize,
    /// No more is read: a limit was met, or the drop is no longer waited for.
    ended: bool,
    dropped: Dropped,
}

impl Walk<'_> {
    fn take(&mut self, path: PathBuf, kind: Kind, depth: usize) {
        match kind {
            Kind::File => self.dropped.take(path, self.limits.files),
            Kind::Link => self.dropped.left_out += 1,
            Kind::Folder if self.ended || depth > self.limits.depth => self.dropped.cut = true,
            Kind::Folder => {
                for (path, kind) in self.list(&path) {
                    self.take(path, kind, depth + 1);
                }
            }
        }
    }

    /// What a folder holds, in order, less what is hidden.
    fn list(&mut self, folder: &Path) -> Vec<(PathBuf, Kind)> {
        let mut all = Vec::new();
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) => {
                applog::log(&format!("a dropped folder was not read: {error}"));
                self.dropped.cut = true;
                return all;
            }
        };
        for entry in entries {
            self.entries += 1;
            self.ended = self.stop.load(Ordering::Acquire)
                || self.entries > self.limits.entries
                || self.began.elapsed() >= self.limits.time;
            let Some(entry) = entry.ok().filter(|_| !self.ended) else {
                self.dropped.cut = true;
                break;
            };
            if is_hidden_file(&entry.file_name().to_string_lossy(), attributes(&entry)) {
                continue;
            }
            // A Windows junction is a link here too.
            let kind = match entry.file_type() {
                Ok(is) if is.is_dir() => Kind::Folder,
                Ok(is) if is.is_file() => Kind::File,
                _ => Kind::Link,
            };
            all.push((entry.path(), kind));
        }
        sort(&mut all);
        all
    }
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

/// What a drop being read has to say.
#[derive(Debug)]
pub enum News {
    /// There are folders in it, which are read now; the files dropped beside them.
    Folders(Vec<PathBuf>),
    Read(Dropped),
}

/// Runs before a drop is read, on the thread that reads it: a test holds it as a dead disk does.
pub type Before = Arc<dyn Fn() + Send + Sync>;

/// Reads drops, each on a thread of its own.
pub struct Reader {
    before: Before,
    wake: Waker,
    reading: Arc<AtomicUsize>,
}

struct Reading(Arc<AtomicUsize>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Reader {
    pub fn new(wake: Waker) -> Self {
        Self::with(Arc::new(|| {}), wake)
    }

    pub fn with(before: Before, wake: Waker) -> Self {
        Self {
            before,
            wake,
            reading: Arc::default(),
        }
    }

    /// Starts reading a drop; `None`: too many are being read, or no thread could be started.
    /// `stop`: nobody waits for it any more.
    pub fn start(&self, paths: Vec<PathBuf>, stop: Arc<AtomicBool>) -> Option<Receiver<News>> {
        let reading = Reading(Arc::clone(&self.reading));
        if self.reading.fetch_add(1, Ordering::AcqRel) >= MAX_READING {
            applog::log("a drop was taken by its names: earlier ones are still being read");
            return None;
        }
        let (send, news) = mpsc::channel();
        let (before, wake) = (Arc::clone(&self.before), Arc::clone(&self.wake));
        let started = std::thread::Builder::new()
            .name("dropped files".into())
            .spawn(move || {
                let _reading = reading;
                before();
                // The window may be gone by now: nobody to tell is fine.
                let tell = |send: &Sender<News>, news| {
                    if send.send(news).is_ok() {
                        wake();
                    }
                };
                let folders = |loose| tell(&send, News::Folders(loose));
                if let Some(dropped) = read(&paths, Limits::default(), &stop, folders) {
                    tell(&send, News::Read(dropped));
                }
            });
        match started {
            Ok(_) => Some(news),
            Err(error) => {
                applog::log(&format!("a drop could not be read: {error}"));
                None
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for file in files {
            let path = root.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"").unwrap();
        }
        root
    }

    fn read_in(root: &Path, dropped: &[&str], limits: Limits) -> (Vec<String>, Dropped) {
        let paths: Vec<PathBuf> = dropped.iter().map(|d| root.join(d)).collect();
        let stop = AtomicBool::new(false);
        let read = read(&paths, limits, &stop, |_| {}).unwrap();
        let short = |f: &PathBuf| {
            f.strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/")
        };
        (read.files.iter().map(short).collect(), read)
    }

    #[test]
    fn folders_and_files_are_one_run_and_hidden_files_and_links_are_left_out() {
        let root = tree(&[
            "Show/10.wav",
            "Show/2.wav",
            "Show/Act 1/b.mov",
            "Show/Act 1/a.wav",
            "Show/notes.txt",
            "Show/._2.wav",
            "Show/.hidden/c.wav",
            "Show/zz.png",
            "alone.wav",
            "later.wav",
        ]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let show = root.path().join("Show");
            symlink(&show, show.join("loop")).unwrap();
            symlink(root.path().join("alone.wav"), show.join("link.wav")).unwrap();
            symlink(&show, root.path().join("linked")).unwrap();
        }
        let (files, read) = read_in(
            root.path(),
            &["later.wav", "Show", "alone.wav"],
            Limits::default(),
        );
        let expected = [
            "alone.wav",
            "later.wav",
            "Show/2.wav",
            "Show/10.wav",
            "Show/Act 1/a.wav",
            "Show/Act 1/b.mov",
            "Show/zz.png",
        ];
        assert_eq!(files, expected);
        let links = if cfg!(unix) { 2 } else { 0 };
        assert_eq!((read.left_out, read.over, read.cut), (1 + links, 0, false));
        #[cfg(unix)]
        {
            let (files, read) = read_in(root.path(), &["linked"], Limits::default());
            assert_eq!((files.len(), read.left_out), (0, 1), "a link dropped");
        }
        // Loose files alone stay as they came.
        let (files, _) = read_in(root.path(), &["later.wav", "alone.wav"], Limits::default());
        assert_eq!(files, ["later.wav", "alone.wav"]);
    }

    #[test]
    fn each_limit_ends_the_reading_and_says_so() {
        let root = tree(&[
            "Show/1.wav",
            "Show/2.wav",
            "Show/3.wav",
            "Show/in/deep/4.wav",
        ]);
        let usual = Limits::default();
        let with = |limits| read_in(root.path(), &["Show"], limits);

        let (files, read) = with(Limits { files: 2, ..usual });
        assert_eq!(files, ["Show/1.wav", "Show/2.wav"]);
        assert_eq!((read.over, read.cut), (2, false));

        let (files, read) = with(Limits { depth: 1, ..usual });
        assert_eq!((files.len(), read.cut), (3, true));
        let (files, read) = with(Limits { depth: 2, ..usual });
        assert_eq!((files.len(), read.cut), (4, false));

        let (files, read) = with(Limits {
            entries: 2,
            ..usual
        });
        assert!(files.len() <= 2 && read.cut);

        let time = Duration::ZERO;
        let (files, read) = with(Limits { time, ..usual });
        assert_eq!((files.len(), read.cut), (0, true));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_is_said_and_the_others_are_taken() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tree(&["Show/1.wav", "Show/shut/2.wav"]);
        let shut = root.path().join("Show/shut");
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
        let (files, read) = read_in(root.path(), &["Show"], Limits::default());
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!((files, read.cut), (vec!["Show/1.wav".to_owned()], true));
    }
}
