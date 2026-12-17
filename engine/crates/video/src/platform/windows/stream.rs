// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows: a file opened by openLab itself, handed to Media Foundation as a stream. Media
//! Foundation's own file opening keeps others from writing the file while a movie is read, so
//! an editor saving over a movie in a show would be refused; a file opened here leaves others
//! free to write, rename and delete it, as every other file openLab reads does. What is then
//! read is checked as it is decoded, so a file changed under a playing cue breaks that cue.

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
}

/// The file at `path` as a stream for Media Foundation.
pub fn open(path: &str) -> std::io::Result<IStream> {
    let file = File::open(path)?;
    Ok(FileStream {
        file: Mutex::new(file),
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
        let size = self.file().metadata().map_err(|e| failed(&e))?.len();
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
        let stream = open(path.to_str().unwrap()).unwrap();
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
}
