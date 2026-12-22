// SPDX-License-Identifier: GPL-3.0-or-later

//! A movie's file kept open from the first stream that reads it, so every later stream of the
//! same voice (a seek, an edited plan, another device) reads that very file, whatever has taken
//! its place at its path since.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;

use symphonia::core::io::MediaSource;

use crate::decode::MediaError;

/// The file its first stream opened, shared by its clones. Every default one is its own: two
/// voices never share a file through it.
#[derive(Clone, Default)]
pub struct KeptFile(Arc<OnceLock<Arc<Kept>>>);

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
        write!(f, "KeptFile({})", self.0.get().is_some())
    }
}

struct Kept {
    /// `None` only while it is dropped.
    file: Option<File>,
    len: u64,
}

impl Kept {
    fn file(&self) -> io::Result<&File> {
        self.file
            .as_ref()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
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
    /// Reads the file kept, or the one `open` opens, which is kept from then on. A file that has
    /// another length than when it was first opened was written over in its place: what the
    /// voice played is gone ([`MediaError::Changed`]). Blocking.
    pub(crate) fn reader(
        &self,
        open: impl FnOnce() -> Result<File, MediaError>,
    ) -> Result<KeptReader, MediaError> {
        let len = |file: &File| {
            file.metadata()
                .map(|m| m.len())
                .map_err(|e| MediaError::Io(e.to_string()))
        };
        if self.0.get().is_none() {
            let file = open()?;
            let len = len(&file)?;
            // Another stream may have opened it meanwhile: that one is kept.
            let _ = self.0.set(Arc::new(Kept {
                file: Some(file),
                len,
            }));
        }
        let kept = Arc::clone(self.0.get().ok_or(MediaError::Changed)?);
        if len(kept.file().map_err(|e| MediaError::Io(e.to_string()))?)? != kept.len {
            return Err(MediaError::Changed);
        }
        Ok(KeptReader { kept, pos: 0 })
    }
}

/// One stream's reading of a kept file: its own position, so streams never move each other's.
pub(crate) struct KeptReader {
    kept: Arc<Kept>,
    pos: u64,
}

impl KeptReader {
    pub(crate) fn len(&self) -> u64 {
        self.kept.len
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
    fn a_kept_file_written_over_in_its_place_is_told() {
        let dir = Dir::new("kept-1");
        let path = dir.0.join("a");
        std::fs::write(&path, "first").unwrap();
        let kept = KeptFile::default();
        assert_eq!(text(&kept, &path).unwrap(), "first");
        std::fs::write(&path, "other than it").unwrap();
        assert!(matches!(text(&kept, &path), Err(MediaError::Changed)));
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
