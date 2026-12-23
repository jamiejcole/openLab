// SPDX-License-Identifier: GPL-3.0-or-later

//! A movie's file kept open from the first stream that reads it, so every later stream of the
//! same voice (a seek, an edited plan, another device) reads that very file, whatever has taken
//! its place at its path since. That file written over in its place is read as it is then, as its
//! picture is; whoever opens a stream of it checks that its sound is still of the same kind, and
//! if it no longer opens or is cut short tries the one at its path, kept from then on if that
//! opens.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

use openlab_core::stage_link::FileId;
use symphonia::core::io::MediaSource;

use crate::decode::MediaError;
use crate::mp4_check::cut_short;

/// The file its first stream opened, shared by its clones. Every default one is its own: two
/// voices never share a file through it.
#[derive(Clone, Default)]
pub struct KeptFile(Arc<Mutex<Slot>>);

#[derive(Default)]
struct Slot {
    kept: Option<Arc<Kept>>,
    /// The file the first stream must find.
    must_be: Option<FileId>,
    /// It found another.
    refused: bool,
}

/// Always equal: a `MovieTrack` names the same track of the same path whether or not its file is
/// open yet.
impl PartialEq for KeptFile {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for KeptFile {}

impl fmt::Debug for KeptFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeptFile({})", self.is_open())
    }
}

struct Kept {
    /// `None` only while it is dropped.
    file: Option<File>,
    id: Option<FileId>,
}

impl Kept {
    fn file(&self) -> io::Result<&File> {
        (self.file.as_ref()).ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

/// The last user of the file may be the control thread, which must not wait for a volume that
/// does not answer: it is closed on a thread of its own.
impl Drop for Kept {
    fn drop(&mut self) {
        static CLOSER: OnceLock<Option<Sender<File>>> = OnceLock::new();
        let closer = CLOSER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<File>();
            thread::Builder::new()
                .name("openlab-close".to_owned())
                .spawn(move || rx.into_iter().for_each(drop))
                .ok()
                .map(|_| tx)
        });
        if let (Some(file), Some(closer)) = (self.file.take(), closer) {
            let _ = closer.send(file);
        }
    }
}

impl KeptFile {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a stream has opened the file.
    pub fn is_open(&self) -> bool {
        self.lock().kept.is_some()
    }

    /// Which file it is, once a stream has opened it (none where the volume does not tell). It
    /// was asked when it was opened: nothing is read here.
    pub fn id(&self) -> Option<FileId> {
        self.lock().kept.as_ref()?.id
    }

    /// Whether the file kept is `file`, as far as the volume tells. Not opened yet: `true`, and
    /// a stream that then finds another there fails with [`MediaError::Changed`] before it reads
    /// any of it ([`Self::refused`]).
    pub fn must_be(&self, file: FileId) -> bool {
        let mut slot = self.lock();
        match &slot.kept {
            Some(kept) => kept.id.is_none_or(|id| id == file),
            None => {
                slot.must_be = Some(file);
                true
            }
        }
    }

    /// Whether a stream found another file than [`Self::must_be`] asked for.
    pub fn refused(&self) -> bool {
        self.lock().refused
    }

    /// Whether the file kept is a movie only partly written, so its streams end early or never
    /// start. Blocking.
    pub(crate) fn is_cut_short(&self) -> bool {
        (self.reader(|| Err(MediaError::Worker))).is_ok_and(|mut f| cut_short(&mut f))
    }

    /// Keeps the file `other` keeps from now on, for every clone.
    pub(crate) fn take_over(&self, other: &Self) {
        let file = other.lock().kept.clone();
        self.lock().kept = file;
    }

    /// Reads the file kept, or the one `open` opens, which is kept from then on. Blocking.
    pub(crate) fn reader(
        &self,
        open: impl FnOnce() -> Result<File, MediaError>,
    ) -> Result<KeptReader, MediaError> {
        let held = self.lock().kept.clone();
        let kept = match held {
            Some(kept) => kept,
            None => {
                let file = open()?;
                let id = file.metadata().ok().and_then(|about| FileId::of(&about));
                let file = Arc::new(Kept {
                    file: Some(file),
                    id,
                });
                let mut slot = self.lock();
                let other = matches!((slot.must_be, id), (Some(must), Some(id)) if must != id);
                if slot.kept.is_none() && other {
                    slot.refused = true;
                    drop(slot);
                    return Err(MediaError::Changed);
                }
                // Another stream may have opened it meanwhile: that one is kept.
                Arc::clone(slot.kept.get_or_insert(file))
            }
        };
        let len = (kept.file())
            .and_then(File::metadata)
            .map_err(|e| MediaError::Io(e.to_string()))?
            .len();
        Ok(KeptReader { kept, len, pos: 0 })
    }
}

/// One stream's reading of a kept file: its own position, so streams never move each other's.
pub(crate) struct KeptReader {
    kept: Arc<Kept>,
    /// The file's length when this stream opened.
    len: u64,
    pos: u64,
}

impl KeptReader {
    pub(crate) fn len(&self) -> u64 {
        self.len
    }
}

impl Read for KeptReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let file = self.kept.file()?;
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(file, buf, self.pos)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(file, buf, self.pos)?;
        self.pos = self.pos.saturating_add(n as u64);
        Ok(n)
    }
}

impl Seek for KeptReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len().checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        self.pos = target.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the file",
            )
        })?;
        Ok(self.pos)
    }
}

impl MediaSource for KeptReader {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A folder of the test's own, gone with it.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("openlab-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn text(kept: &KeptFile, path: &Path) -> Result<String, MediaError> {
        let open = || File::open(path).map_err(|e| MediaError::Io(e.to_string()));
        let mut out = String::new();
        let mut reader = kept.reader(open)?;
        reader.read_to_string(&mut out).unwrap();
        Ok(out)
    }

    #[test]
    fn a_kept_file_reads_the_first_one_opened_after_another_took_its_place() {
        let dir = Dir::new("kept-0");
        let (path, new) = (dir.0.join("a"), dir.0.join("b"));
        std::fs::write(&path, "first").unwrap();
        std::fs::write(&new, "second").unwrap();
        let kept = KeptFile::default();
        let again = kept.clone();
        assert_eq!(text(&kept, &path).unwrap(), "first");
        std::fs::rename(&new, &path).unwrap();
        assert_eq!(text(&again, &path).unwrap(), "first");
        assert_eq!(text(&KeptFile::default(), &path).unwrap(), "second");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(text(&again, &path).unwrap(), "first");
    }

    #[test]
    fn a_kept_file_tells_itself_from_another_put_in_its_place() {
        let dir = Dir::new("kept-4");
        let (path, new) = (dir.0.join("a"), dir.0.join("b"));
        std::fs::write(&path, "first").unwrap();
        std::fs::write(&new, "the second").unwrap();
        let (kept, again, other) = <(KeptFile, KeptFile, KeptFile)>::default();
        assert_eq!(kept.id(), None, "not open yet");
        text(&kept, &path).unwrap();
        text(&again, &path).unwrap();
        assert!(kept.id().is_some());
        assert_eq!(kept.id(), again.id(), "one file opened twice");
        std::fs::rename(&new, &path).unwrap();
        text(&other, &path).unwrap();
        assert_ne!(kept.id(), other.id(), "another at the path");
    }

    /// A file that must be one already open elsewhere: another found at its path is refused, now
    /// and at every later try, and never kept; that very one is read.
    #[test]
    fn a_file_that_must_be_another_is_refused_unread() {
        let dir = Dir::new("kept-5");
        let (path, new) = (dir.0.join("a"), dir.0.join("b"));
        std::fs::write(&path, "first").unwrap();
        std::fs::write(&new, "the second").unwrap();
        let (first, same, late) = <(KeptFile, KeptFile, KeptFile)>::default();
        text(&first, &path).unwrap();
        let id = first.id().unwrap();
        assert!(same.must_be(id) && late.must_be(id), "not open yet");
        assert_eq!(text(&same, &path).unwrap(), "first");
        assert!(!same.refused());
        std::fs::rename(&new, &path).unwrap();
        for _ in 0..2 {
            assert_eq!(text(&late, &path), Err(MediaError::Changed));
        }
        assert!(late.refused() && !late.is_open());
        let second = KeptFile::default();
        text(&second, &path).unwrap();
        assert!(!second.must_be(id), "open, and another");
    }

    #[test]
    fn a_kept_file_written_over_in_its_place_is_read_as_it_is_now() {
        let dir = Dir::new("kept-1");
        let path = dir.0.join("a");
        std::fs::write(&path, "first").unwrap();
        let kept = KeptFile::default();
        assert_eq!(text(&kept, &path).unwrap(), "first");
        std::fs::write(&path, "other than it").unwrap();
        assert_eq!(text(&kept, &path).unwrap(), "other than it");
    }

    #[test]
    fn a_kept_file_not_there_is_opened_again_by_the_next_stream() {
        let dir = Dir::new("kept-2");
        let path = dir.0.join("a");
        let kept = KeptFile::default();
        assert!(text(&kept, &path).is_err());
        std::fs::write(&path, "late").unwrap();
        assert_eq!(text(&kept, &path).unwrap(), "late");
    }

    #[test]
    fn streams_of_a_kept_file_do_not_move_each_other() {
        let dir = Dir::new("kept-3");
        let path = dir.0.join("a");
        std::fs::write(&path, "0123456789").unwrap();
        let kept = KeptFile::default();
        let open = || File::open(&path).map_err(|e| MediaError::Io(e.to_string()));
        let mut a = kept.reader(open).unwrap();
        let mut b = kept.reader(open).unwrap();
        let mut two = [0u8; 2];
        a.seek(SeekFrom::Start(4)).unwrap();
        b.read_exact(&mut two).unwrap();
        assert_eq!(&two, b"01");
        a.read_exact(&mut two).unwrap();
        assert_eq!(&two, b"45");
        assert_eq!(b.seek(SeekFrom::End(-1)).unwrap(), 9);
        assert!(b.seek(SeekFrom::Current(-10)).is_err());
    }
}
