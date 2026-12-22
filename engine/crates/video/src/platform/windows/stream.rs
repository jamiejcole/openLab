// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows: a file opened by openLab itself, handed to Media Foundation as a stream. Media
//! Foundation's own file opening keeps others from writing the file while a movie is read, so
//! an editor saving over a movie in a show would be refused; a file opened here leaves others
//! free to write, rename and delete it, as every other file openLab reads does. What is then
//! read is checked as it is decoded, so a file changed under a playing cue breaks that cue.
//!
//! A movie keeps the file it was opened from (`again`): its later readers read that very file,
//! whatever has taken its place at its path since, as its sound does.
//!
//! A file cut short under a movie being read reads as zeros up to the length its index says
//! (`keep`): Media Foundation reads a movie well ahead of the frame it hands out, and a read
//! cut short there fails the whole reader at once, seconds before the play position meets the
//! damage, losing the good frames before it. The movie's reader finds a frame whose data is
//! not all in the file by the index and fails there instead (`media.rs`). Where zeros were
//! read is kept (`Zeroed`): a frame decoded from them is refused even once the file is whole
//! again (a movie saved over itself in place while it plays is cut, then written back).

use std::ffi::c_void;
use std::fs::File;
use std::io::ErrorKind;
use std::os::windows::fs::FileExt;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows::Win32::Foundation::{
    E_FAIL, E_NOTIMPL, HANDLE, S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION,
    STG_E_INVALIDPOINTER,
};
use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
use windows::Win32::System::Com::{
    ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STGM_READ,
    STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::core::{HRESULT, Ref, Result};
use windows_core::implement;

/// A file read as a stream: reads and seeks only.
#[implement(IStream)]
struct FileStream {
    file: Arc<File>,
    /// Where the next read starts: the stream's own, as the file may be another stream's too.
    at: Mutex<u64>,
    /// How long the stream is at least: the part of it the file no longer holds reads as zeros.
    keep: u64,
    zeroed: Zeroed,
}

/// The lowest place in a file any of its streams has read as zeros, shared by every stream
/// opened for one movie and by that movie's reader. Only ever lowered: data read from there on
/// may have been zeros, whatever the file holds now.
#[derive(Clone, Debug)]
pub struct Zeroed(Arc<AtomicU64>);

impl Default for Zeroed {
    fn default() -> Self {
        Self(Arc::new(AtomicU64::new(u64::MAX)))
    }
}

impl Zeroed {
    /// Where zeros were first read in the file, if they ever were.
    pub fn from(&self) -> Option<u64> {
        Some(self.0.load(Ordering::Acquire)).filter(|&at| at != u64::MAX)
    }

    fn mark(&self, at: u64) {
        self.0.fetch_min(at, Ordering::AcqRel);
    }
}

/// `file` as a stream for Media Foundation, at least `keep` bytes long (0: the file's own
/// length); where it reads zeros is marked in `zeroed`.
pub fn open(file: Arc<File>, keep: u64, zeroed: Zeroed) -> IStream {
    FileStream {
        file,
        at: Mutex::new(0),
        keep,
        zeroed,
    }
    .into()
}

/// The file `held`, opened from `path`, for another reader. Opened anew while the path still
/// names it: Windows does one thing at a time with an open file, so a read that waits for a slow
/// volume would hold up whoever asks the held one its length. With another file there by now,
/// or none, `held` itself, unless that no longer answers (its network drive was away since).
pub fn again(path: &str, held: &Arc<File>) -> Arc<File> {
    match File::open(path) {
        Ok(file) if same(&file, held) || held.metadata().is_err() => Arc::new(file),
        _ => Arc::clone(held),
    }
}

/// Whether two open files are one and the same; not when the volume tells nothing about them.
fn same(a: &File, b: &File) -> bool {
    let about = |file: &File| {
        let mut about = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: a live file's handle, and a local the answer is written to during the call.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut about) }.ok()?;
        Some(about)
    };
    (about(a).zip(about(b))).is_some_and(|(a, b)| told_the_same(&a, &b))
}

/// Whether what a volume tells of two open files is of one file: by its number, or by its length
/// and times where the volume gives no number (all zeros, or all ones for one too long to tell).
fn told_the_same(a: &BY_HANDLE_FILE_INFORMATION, b: &BY_HANDLE_FILE_INFORMATION) -> bool {
    let number = |of: &BY_HANDLE_FILE_INFORMATION| {
        Some((of.nFileIndexHigh, of.nFileIndexLow))
            .filter(|n| ![(0, 0), (u32::MAX, u32::MAX)].contains(n))
    };
    let length = |of: &BY_HANDLE_FILE_INFORMATION| (of.nFileSizeHigh, of.nFileSizeLow);
    a.dwVolumeSerialNumber == b.dwVolumeSerialNumber
        && number(a) == number(b)
        && (number(a).is_some()
            || (length(a) == length(b)
                && a.ftCreationTime == b.ftCreationTime
                && a.ftLastWriteTime == b.ftLastWriteTime))
}

fn failed(e: &std::io::Error) -> HRESULT {
    e.raw_os_error()
        .and_then(|code| u32::try_from(code).ok())
        .map_or(E_FAIL, HRESULT::from_win32)
}

impl FileStream_Impl {
    fn at(&self) -> std::sync::MutexGuard<'_, u64> {
        self.at.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ISequentialStream_Impl for FileStream_Impl {
    fn Read(&self, into: *mut c_void, length: u32, read: *mut u32) -> HRESULT {
        if into.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        // SAFETY: the stream's contract: `into` is `length` bytes the caller lets us write for
        // this call.
        let buffer = unsafe { std::slice::from_raw_parts_mut(into.cast::<u8>(), length as usize) };
        let mut at = self.at();
        let mut done = 0;
        while let Some(rest) = buffer.get_mut(done..).filter(|rest| !rest.is_empty()) {
            match self.file.seek_read(rest, *at) {
                Ok(0) => break,
                Ok(n) => {
                    done += n;
                    *at = at.saturating_add(n as u64);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return failed(&e),
            }
        }
        // Past the file's end but short of `keep`: zeros, and the place moves on past them.
        if done < buffer.len() {
            let zeros = usize::try_from(self.keep.saturating_sub(*at))
                .unwrap_or(usize::MAX)
                .min(buffer.len() - done);
            if zeros > 0 {
                self.zeroed.mark(*at);
                *at = at.saturating_add(zeros as u64);
                if let Some(rest) = buffer.get_mut(done..done + zeros) {
                    rest.fill(0);
                }
                done += zeros;
            }
        }
        if !read.is_null() {
            // SAFETY: a count the caller asked for, at a place it gave.
            unsafe { read.write(u32::try_from(done).unwrap_or(length)) };
        }
        if done == buffer.len() { S_OK } else { S_FALSE }
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for FileStream_Impl {
    fn Seek(&self, by: i64, origin: STREAM_SEEK, at: *mut u64) -> Result<()> {
        let mut now = self.at();
        let from = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *now,
            STREAM_SEEK_END => self.file.metadata().map_err(|e| failed(&e))?.len(),
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        *now = (from.checked_add_signed(by)).ok_or(STG_E_INVALIDFUNCTION)?;
        if !at.is_null() {
            // SAFETY: a place the caller gave for the new position.
            unsafe { at.write(*now) };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, stat: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if stat.is_null() {
            return Err(STG_E_INVALIDPOINTER.into());
        }
        let size = (self.file.metadata().map_err(|e| failed(&e))?.len()).max(self.keep);
        // SAFETY: a place the caller gave for the answer; no name is given, so there is nothing
        // for it to free.
        unsafe {
            stat.write(STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: size,
                grfMode: STGM_READ,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stream reads the file whole and in parts, seeks from each origin, tells its size,
    /// and leaves the file open to others writing it.
    #[test]
    fn a_stream_reads_and_seeks_its_file_and_leaves_it_open_to_writers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        std::fs::write(&path, (0..100u8).collect::<Vec<_>>()).unwrap();
        let file = Arc::new(File::open(&path).unwrap());
        let stream = open(file, 0, Zeroed::default());
        let mut buffer = [0u8; 10];
        let mut read = 0;
        // SAFETY: a live stream; the buffer, its length and the count are alive for each call.
        unsafe {
            stream.Seek(95, STREAM_SEEK_SET, None).unwrap();
            let end = stream.Read(buffer.as_mut_ptr().cast(), 10, Some(&mut read));
            assert_eq!(
                (end, read, &buffer[..5]),
                (S_FALSE, 5, &[95, 96, 97, 98, 99][..])
            );
            let mut at = 0;
            stream.Seek(-20, STREAM_SEEK_END, Some(&mut at)).unwrap();
            stream.Seek(5, STREAM_SEEK_CUR, Some(&mut at)).unwrap();
            assert_eq!(at, 85);
            let whole = stream.Read(buffer.as_mut_ptr().cast(), 10, Some(&mut read));
            assert_eq!((whole, read, buffer[0]), (S_OK, 10, 85));
            assert!(stream.Seek(-1, STREAM_SEEK_SET, None).is_err());
            let mut stat = STATSTG::default();
            stream.Stat(&mut stat, STATFLAG(1)).unwrap();
            assert_eq!(stat.cbSize, 100);
        }
        let file = std::fs::OpenOptions::new().write(true).open(&path);
        assert!(file.is_ok(), "{file:?}");
        file.unwrap().set_len(50).unwrap();
    }

    /// Another reader of a file gets it opened anew while its path names it, written over in its
    /// place too; the file held once another took its place or it is gone.
    #[test]
    fn another_reader_gets_the_file_held_whatever_its_path_names() {
        let dir = tempfile::tempdir().unwrap();
        let (path, new) = (dir.path().join("file.bin"), dir.path().join("new.bin"));
        std::fs::write(&path, "first").unwrap();
        let held = Arc::new(File::open(&path).unwrap());
        let read = || {
            let file = again(path.to_str().unwrap(), &held);
            let mut text = [0u8; 8];
            let n = file.seek_read(&mut text, 0).unwrap();
            let text = String::from_utf8(text[..n].to_vec()).unwrap();
            (text, Arc::ptr_eq(&file, &held))
        };
        assert_eq!(read(), ("first".to_owned(), false));
        std::fs::write(&path, "over").unwrap();
        assert_eq!(read(), ("over".to_owned(), false));
        std::fs::write(&new, "second").unwrap();
        std::fs::rename(&new, &path).unwrap();
        assert_eq!(read(), ("over".to_owned(), true));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read(), ("over".to_owned(), true));
    }

    /// A volume that numbers its files is believed whatever else it tells; one that does not
    /// (all zeros or all ones) is asked the files' length and times.
    #[test]
    fn two_open_files_are_told_apart_by_number_or_by_length_and_times() {
        let file = |number: u32, length, written| BY_HANDLE_FILE_INFORMATION {
            nFileIndexHigh: number,
            nFileIndexLow: number,
            nFileSizeLow: length,
            ftLastWriteTime: windows::Win32::Foundation::FILETIME {
                dwLowDateTime: written,
                dwHighDateTime: 0,
            },
            ..Default::default()
        };
        assert!(told_the_same(&file(7, 10, 1), &file(7, 20, 2)));
        assert!(!told_the_same(&file(7, 10, 1), &file(8, 10, 1)));
        for none in [0, u32::MAX] {
            assert!(told_the_same(&file(none, 10, 1), &file(none, 10, 1)));
            assert!(!told_the_same(&file(none, 10, 1), &file(none, 20, 1)));
            assert!(!told_the_same(&file(none, 10, 1), &file(none, 10, 2)));
            assert!(!told_the_same(&file(none, 10, 1), &file(7, 10, 1)));
        }
    }

    /// A file cut short under the stream reads as zeros up to the length it is kept at, which
    /// it tells as its size; past that a read comes up short, as at any file's end.
    #[test]
    fn a_file_cut_short_reads_as_zeros_up_to_the_length_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        std::fs::write(&path, vec![7u8; 100]).unwrap();
        let zeroed = Zeroed::default();
        let file = Arc::new(File::open(&path).unwrap());
        let stream = open(file, 100, zeroed.clone());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(50)
            .unwrap();
        let mut buffer = [1u8; 20];
        let mut read = 0;
        // SAFETY: a live stream; the buffer, its length and the count are alive for each call.
        unsafe {
            stream.Seek(40, STREAM_SEEK_SET, None).unwrap();
            let whole = stream.Read(buffer.as_mut_ptr().cast(), 10, Some(&mut read));
            assert_eq!((whole, read, zeroed.from()), (S_OK, 10, None));
            stream.Seek(40, STREAM_SEEK_SET, None).unwrap();
            let across = stream.Read(buffer.as_mut_ptr().cast(), 20, Some(&mut read));
            assert_eq!((across, read), (S_OK, 20));
            assert_eq!(
                (&buffer[..10], &buffer[10..]),
                (&[7u8; 10][..], &[0u8; 10][..])
            );
            let mut at = 0;
            stream.Seek(0, STREAM_SEEK_CUR, Some(&mut at)).unwrap();
            assert_eq!(at, 60, "the place moved on past the zeros");
            assert_eq!(zeroed.from(), Some(50), "where the zeros were read from");
            stream.Seek(90, STREAM_SEEK_SET, None).unwrap();
            let end = stream.Read(buffer.as_mut_ptr().cast(), 20, Some(&mut read));
            assert_eq!((end, read, &buffer[..10]), (S_FALSE, 10, &[0u8; 10][..]));
            let mut stat = STATSTG::default();
            stream.Stat(&mut stat, STATFLAG(1)).unwrap();
            assert_eq!(stat.cbSize, 100);
        }
    }

    /// Where a stream read zeros stays marked once the file is whole again: a movie saved over
    /// itself in place is cut, then written back, under Media Foundation's reading ahead. Data
    /// read later from below the mark does not lift it.
    #[test]
    fn where_zeros_were_read_stays_marked_after_the_file_grows_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        std::fs::write(&path, vec![7u8; 100]).unwrap();
        let zeroed = Zeroed::default();
        // One file under both, each at its own place.
        let file = Arc::new(File::open(&path).unwrap());
        let stream = open(Arc::clone(&file), 100, zeroed.clone());
        let other = open(file, 100, zeroed.clone());
        let writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        writer.set_len(70).unwrap();
        let mut buffer = [1u8; 20];
        let mut read = 0;
        // SAFETY: live streams; the buffer, its length and the count are alive for each call.
        unsafe {
            stream.Seek(80, STREAM_SEEK_SET, None).unwrap();
            let past = stream.Read(buffer.as_mut_ptr().cast(), 10, Some(&mut read));
            assert_eq!((past, read, zeroed.from()), (S_OK, 10, Some(80)));
            other.Seek(60, STREAM_SEEK_SET, None).unwrap();
            let across = other.Read(buffer.as_mut_ptr().cast(), 20, Some(&mut read));
            assert_eq!((across, read, zeroed.from()), (S_OK, 20, Some(70)));
            writer.set_len(100).unwrap();
            stream.Seek(60, STREAM_SEEK_SET, None).unwrap();
            let whole = stream.Read(buffer.as_mut_ptr().cast(), 20, Some(&mut read));
            assert_eq!((whole, read), (S_OK, 20));
        }
        assert_eq!(
            zeroed.from(),
            Some(70),
            "the lowest place zeros were read from"
        );
    }
}
