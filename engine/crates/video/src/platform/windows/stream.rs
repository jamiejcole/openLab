// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows: a file opened by openLab itself, handed to Media Foundation as a stream. Media
//! Foundation's own file opening keeps others from writing the file while a movie is read, so
//! an editor saving over a movie in a show would be refused; a file opened here leaves others
//! free to write, rename and delete it, as every other file openLab reads does. What is then
//! read is checked as it is decoded, so a file changed under a playing cue breaks that cue.
//!
//! A file cut short under a movie being read reads as zeros up to the length its index says
//! (`keep`): Media Foundation reads a movie well ahead of the frame it hands out, and a read
//! cut short there fails the whole reader at once, seconds before the play position meets the
//! damage, losing the good frames before it. The movie's reader finds a frame whose data is
//! not all in the file by the index and fails there instead (`media.rs`).

use std::ffi::c_void;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::sync::{Mutex, PoisonError};

use windows::Win32::Foundation::{
    E_FAIL, E_NOTIMPL, S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION,
    STG_E_INVALIDPOINTER,
};
use windows::Win32::System::Com::{
    ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC, STGM_READ,
    STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::core::{HRESULT, Ref, Result};
use windows_core::implement;

/// A file read as a stream: reads and seeks only.
#[implement(IStream)]
struct FileStream {
    file: Mutex<File>,
    /// How long the stream is at least: the part of it the file no longer holds reads as zeros.
    keep: u64,
}

/// The file at `path` as a stream for Media Foundation, at least `keep` bytes long (0: the
/// file's own length).
pub fn open(path: &str, keep: u64) -> std::io::Result<IStream> {
    let file = File::open(path)?;
    Ok(FileStream {
        file: Mutex::new(file),
        keep,
    }
    .into())
}

fn failed(e: &std::io::Error) -> HRESULT {
    e.raw_os_error()
        .and_then(|code| u32::try_from(code).ok())
        .map_or(E_FAIL, HRESULT::from_win32)
}

impl FileStream_Impl {
    fn file(&self) -> std::sync::MutexGuard<'_, File> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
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
        let mut file = self.file();
        let mut done = 0;
        while let Some(rest) = buffer.get_mut(done..).filter(|rest| !rest.is_empty()) {
            match file.read(rest) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return failed(&e),
            }
        }
        // Past the file's end but short of `keep`: zeros, and the place moves on past them.
        if done < buffer.len() {
            let at = match file.stream_position() {
                Ok(at) => at,
                Err(e) => return failed(&e),
            };
            let zeros = usize::try_from(self.keep.saturating_sub(at))
                .unwrap_or(usize::MAX)
                .min(buffer.len() - done);
            if zeros > 0 {
                let by = i64::try_from(zeros).unwrap_or(i64::MAX);
                if let Err(e) = file.seek(SeekFrom::Current(by)) {
                    return failed(&e);
                }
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
        let to = match origin {
            STREAM_SEEK_SET => {
                SeekFrom::Start(u64::try_from(by).map_err(|_| STG_E_INVALIDFUNCTION)?)
            }
            STREAM_SEEK_CUR => SeekFrom::Current(by),
            STREAM_SEEK_END => SeekFrom::End(by),
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        let now = self.file().seek(to).map_err(|e| failed(&e))?;
        if !at.is_null() {
            // SAFETY: a place the caller gave for the new position.
            unsafe { at.write(now) };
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
        let size = (self.file().metadata().map_err(|e| failed(&e))?.len()).max(self.keep);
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
        let stream = open(path.to_str().unwrap(), 0).unwrap();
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

    /// A file cut short under the stream reads as zeros up to the length it is kept at, which
    /// it tells as its size; past that a read comes up short, as at any file's end.
    #[test]
    fn a_file_cut_short_reads_as_zeros_up_to_the_length_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.bin");
        std::fs::write(&path, vec![7u8; 100]).unwrap();
        let stream = open(path.to_str().unwrap(), 100).unwrap();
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
            let across = stream.Read(buffer.as_mut_ptr().cast(), 20, Some(&mut read));
            assert_eq!((across, read), (S_OK, 20));
            assert_eq!(
                (&buffer[..10], &buffer[10..]),
                (&[7u8; 10][..], &[0u8; 10][..])
            );
            let mut at = 0;
            stream.Seek(0, STREAM_SEEK_CUR, Some(&mut at)).unwrap();
            assert_eq!(at, 60, "the place moved on past the zeros");
            stream.Seek(90, STREAM_SEEK_SET, None).unwrap();
            let end = stream.Read(buffer.as_mut_ptr().cast(), 20, Some(&mut read));
            assert_eq!((end, read, &buffer[..10]), (S_FALSE, 10, &[0u8; 10][..]));
            let mut stat = STATSTG::default();
            stream.Stat(&mut stat, STATFLAG(1)).unwrap();
            assert_eq!(stat.cbSize, 100);
        }
    }
}
