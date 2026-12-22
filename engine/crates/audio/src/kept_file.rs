// SPDX-License-Identifier: GPL-3.0-or-later

//! A movie's file kept open from the first stream that reads it, so every later stream of the
//! same voice (a seek, an edited plan, another device) reads that very file, whatever has taken
//! its place at its path since. A file changed in its own place is told by what matters to those
//! that read it ([`movie_facts`]): one that got other tags or more spare space is still the movie
//! it was, one another movie was written over is not.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::SystemTime;

use symphonia::core::io::MediaSource;

use crate::decode::MediaError;
use crate::movie_facts::movie_facts;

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
    file: Arc<OpenFile>,
    /// What it held when it was first opened.
    facts: u64,
    /// The file as it was when it was last found to hold that.
    seen: Mutex<Stamp>,
}

/// A file's length and dates: while they stand, nobody has written to it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    /// When its contents or attributes last changed, which a tool that puts the modified time
    /// back cannot hide (seconds and nanoseconds; Windows does not say).
    changed: (i64, i64),
}

impl Stamp {
    fn of(file: &File) -> io::Result<Self> {
        let m = file.metadata()?;
        #[cfg(unix)]
        let changed = {
            use std::os::unix::fs::MetadataExt as _;
            (m.ctime(), m.ctime_nsec())
        };
        #[cfg(not(unix))]
        let changed = (0, 0);
        Ok(Self {
            len: m.len(),
            modified: m.modified().ok(),
            changed,
        })
    }
}

impl Kept {
    fn new(file: File) -> io::Result<Self> {
        let seen = Stamp::of(&file)?;
        let file = Arc::new(OpenFile(Some(file)));
        let facts = movie_facts(&mut KeptReader::new(&file, seen.len));
        Ok(Self {
            file,
            facts,
            seen: Mutex::new(seen),
        })
    }

    /// Reads the file, if it still holds what it did when it was first opened, however it was
    /// written to since; else [`MediaError::Changed`]. Blocking.
    fn read(&self) -> Result<KeptReader, MediaError> {
        let now = (self.file.get())
            .and_then(Stamp::of)
            .map_err(|e| MediaError::Io(e.to_string()))?;
        let reader = KeptReader::new(&self.file, now.len);
        let seen = || self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if *seen() != now {
            if movie_facts(&mut KeptReader::new(&self.file, now.len)) != self.facts {
                return Err(MediaError::Changed);
            }
            *seen() = now;
        }
        Ok(reader)
    }
}

/// An open file. `None` only while it is dropped.
struct OpenFile(Option<File>);

impl OpenFile {
    fn get(&self) -> io::Result<&File> {
        (self.0.as_ref()).ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

/// The last user of the file may be the control thread, which must not wait for a volume that
/// does not answer: it is closed on a thread of its own.
impl Drop for OpenFile {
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
        if let (Some(file), Some(closer)) = (self.0.take(), closer) {
            let _ = closer.send(file);
        }
    }
}

impl KeptFile {
    /// Reads the file kept, or the one `open` opens, which is kept from then on. A file another
    /// was written over in its place is refused: what the voice played is gone
    /// ([`MediaError::Changed`]). Blocking.
    pub(crate) fn reader(
        &self,
        open: impl FnOnce() -> Result<File, MediaError>,
    ) -> Result<KeptReader, MediaError> {
        if self.0.get().is_none() {
            let kept = Kept::new(open()?).map_err(|e| MediaError::Io(e.to_string()))?;
            // Another stream may have opened it meanwhile: that one is kept.
            let _ = self.0.set(Arc::new(kept));
        }
        self.0.get().ok_or(MediaError::Changed)?.read()
    }

    /// Whether another stream could read the file kept now, as [`Self::reader`] would (one not
    /// open yet can). Blocking.
    pub(crate) fn check(&self) -> Result<(), MediaError> {
        self.0.get().map_or(Ok(()), |kept| kept.read().map(|_| ()))
    }
}

/// One stream's reading of a kept file: its own position, so streams never move each other's.
pub(crate) struct KeptReader {
    file: Arc<OpenFile>,
    len: u64,
    pos: u64,
}

impl KeptReader {
    fn new(file: &Arc<OpenFile>, len: u64) -> Self {
        Self {
            file: Arc::clone(file),
            len,
            pos: 0,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }
}

impl Read for KeptReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let file = self.file.get()?;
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
            SeekFrom::End(n) => self.len.checked_add_signed(n),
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
        assert!(matches!(kept.check(), Err(MediaError::Changed)));
        assert!(matches!(text(&kept, &path), Err(MediaError::Changed)));
    }

    /// A box of an MP4 file.
    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = u32::try_from(body.len() + 8)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    }

    /// The bones of a movie: its media, then one track whose sample sizes are `sizes`, tagged.
    fn bones(media: &[u8], sizes: &[u8], tags: &[u8]) -> Vec<u8> {
        let table = boxed(b"stbl", &boxed(b"stsz", sizes));
        let track = boxed(b"trak", &boxed(b"mdia", &boxed(b"minf", &table)));
        let movie = [track, boxed(b"udta", tags)].concat();
        [boxed(b"mdat", media), boxed(b"moov", &movie)].concat()
    }

    #[test]
    fn a_kept_movie_is_the_same_until_its_tables_or_its_media_change() {
        let dir = Dir::new("kept-4");
        let path = dir.0.join("a");
        let whole = bones(b"media", b"sizes", b"tags");
        let mut cut = whole.clone();
        cut.truncate(10);
        let spare = [whole.clone(), boxed(b"free", &[7; 100])].concat();
        for (now, same) in [
            (bones(b"media", b"sizes", b"other tags than before"), true),
            (spare, true),
            (whole.clone(), true),
            (bones(b"media", b"SIZES", b"tags"), false),
            (bones(b"more media", b"sizes", b"tags"), false),
            (cut, false),
            (Vec::new(), false),
        ] {
            std::fs::write(&path, &whole).unwrap();
            let kept = KeptFile::default();
            let open = || File::open(&path).map_err(|e| MediaError::Io(e.to_string()));
            kept.reader(open).unwrap();
            std::fs::write(&path, &now).unwrap();
            assert_eq!(kept.check().is_ok(), same, "{now:?}");
            let read = kept.reader(open);
            assert_eq!(read.is_ok(), same, "{now:?}");
            if let Ok(mut read) = read {
                let mut bytes = Vec::new();
                read.read_to_end(&mut bytes).unwrap();
                assert_eq!((bytes.len() as u64, bytes), (read.len(), now));
            }
        }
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
