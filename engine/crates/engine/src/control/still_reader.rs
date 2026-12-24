// SPDX-License-Identifier: GPL-3.0-or-later

//! How the small picture of a Video cue's file is made for a computer joined to the show
//! (NET-06): a throwaway stage host process (`openlab-stage --frame`) decodes the file, scales
//! it down and writes it out. As with a probe ([`crate::stage_probe`]), the engine never opens
//! such a file itself, and what the process writes is judged before it is believed.
//!
//! Called on a thread of its own (`guests::stills` starts one at a time), never on the control
//! thread nor a probe worker.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded, select};
use openlab_core::first_frame::{FirstFrame, HEAD, pixel_bytes};
use openlab_core::{MAX_STILL_SIDE, Still};
use ring::digest;

/// How long the process may take before it is killed.
pub const LIMIT: Duration = Duration::from_secs(20);

/// A file's picture; `None`: it gives none. An error says why that is not known, so that it is
/// tried again another time.
pub type Made = Result<Option<FirstFrame>, String>;

/// How a picture is made of a file, a still (`true`) or a movie, by the stage host; tests inject a
/// stand-in. It ends early once the receiver is disconnected: nobody waits any more.
#[derive(Clone)]
pub struct StillMaker(Arc<MakeFn>);

type MakeFn = dyn Fn(&Path, bool, &Receiver<()>) -> Made + Send + Sync;

impl StillMaker {
    pub fn new(make: impl Fn(&Path, bool, &Receiver<()>) -> Made + Send + Sync + 'static) -> Self {
        Self(Arc::new(make))
    }

    /// Makes pictures with `program`, the stage host.
    pub(super) fn with_stage(program: PathBuf) -> Self {
        Self::new(move |file, still, over| run_stage(&program, file, still, LIMIT, over))
    }

    pub(super) fn make(&self, file: &Path, still: bool, over: &Receiver<()>) -> Made {
        (self.0)(file, still, over)
    }
}

impl std::fmt::Debug for StillMaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StillMaker")
    }
}

/// Runs `program --frame` on the file and reads what it writes.
fn run_stage(
    program: &Path,
    file: &Path,
    still: bool,
    limit: Duration,
    over: &Receiver<()>,
) -> Made {
    let started = Instant::now();
    let mut command = Command::new(program);
    command
        .arg("--frame")
        .arg(if still { "still" } else { "movie" })
        .arg(file)
        .arg(MAX_STILL_SIDE.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = crate::platform::spawn::spawn(&mut command)
        .map_err(|e| format!("the stage host could not start ({e})"))?;
    let (tx, answer) = bounded(1);
    let reader = child.stdout.take().map(|out| {
        std::thread::Builder::new()
            .name("openlab-still-output".into())
            .spawn(move || {
                let _ = tx.send(take(out));
            })
    });
    let made = if matches!(reader, Some(Ok(_))) {
        let timeout = crossbeam_channel::after(limit.saturating_sub(started.elapsed()));
        select! {
            recv(answer) -> frame => Ok(frame.unwrap_or(None)),
            recv(over) -> _ => Err("nobody waits for it any more".to_owned()),
            recv(timeout) -> _ => Err("it could not be read in time".to_owned()),
        }
    } else {
        Err("there was no thread to read it on".to_owned())
    };
    // Ended or not, the process goes now: its picture is read, or it has had its time.
    let _ = child.kill();
    let _ = child.wait();
    made
}

/// The picture on `out`: no more is read than its size says, and none for a size a still may not
/// have. Its end is not waited for: another process may hold the pipe open.
fn take(mut out: impl Read) -> Option<FirstFrame> {
    let mut head = [0; HEAD];
    out.read_exact(&mut head).ok()?;
    let mut pixels = vec![0; pixel_bytes(&head)?];
    out.read_exact(&mut pixels).ok()?;
    FirstFrame::from_bytes(&head, pixels)
}

/// The picture as it is sent, named by its size and pixels.
pub fn to_send(frame: &FirstFrame) -> Option<Still> {
    let mut hash = digest::Context::new(&digest::SHA256);
    let (width, height) = frame.size();
    hash.update(&width.to_le_bytes());
    hash.update(&height.to_le_bytes());
    hash.update(frame.rgba());
    let name = hash.finish();
    let id = (name.as_ref().iter().take(16)).fold(String::new(), |id, b| id + &format!("{b:02x}"));
    Still::new(id, frame)
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const PICTURE: &str = r"printf 'OLF1\002\000\000\000\001\000\000\000abcdefgh'";

    /// Runs a stand-in stage host, the shell script `body`, on a file.
    fn made(body: &str, limit: Duration, over: &Receiver<()>) -> Made {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("stage");
        std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        run_stage(&program, Path::new("clip.mov"), false, limit, over)
    }

    #[test]
    fn a_picture_is_read_and_a_file_that_gives_none_is_told_from_one_not_read() {
        let _serial = crate::diag::run_marker::tests::serialize_spawn_and_lock_release();
        let over = crossbeam_channel::never();
        let asked = r#"[ "$*" = "--frame movie clip.mov 320" ] || exit 1"#;
        let frame = made(&format!("{asked}; {PICTURE}"), LIMIT, &over);
        let frame = frame.unwrap().unwrap();
        assert_eq!((frame.size(), frame.rgba()), ((2, 1), &b"abcdefgh"[..]));
        for body in [
            "exit 1",
            "kill -SEGV $$",
            r"printf 'OLF1\002\000\000\000\001\000\000\000abc'",
            r"printf 'OLF1\377\377\000\000\001\000\000\000'; yes",
            "yes",
        ] {
            assert_eq!(made(body, LIMIT, &over), Ok(None), "{body}");
        }
        assert!(made("exec sleep 600", Duration::ZERO, &over).is_err());
        assert!(run_stage(Path::new("/no/stage"), Path::new("x"), true, LIMIT, &over).is_err());
    }

    /// Nobody waits for it any more: its process is killed at once, whatever it is stuck in.
    #[test]
    fn one_given_up_ends_its_process_at_once() {
        let _serial = crate::diag::run_marker::tests::serialize_spawn_and_lock_release();
        let (waits, over) = bounded(0);
        drop(waits);
        assert!(made("exec sleep 600", LIMIT, &over).is_err());
    }

    #[test]
    fn equal_pictures_have_one_name_and_others_another() {
        let frame = |w, h, byte| FirstFrame::new(w, h, vec![byte; 8]).unwrap();
        let id = |frame: &FirstFrame| to_send(frame).unwrap().id().to_owned();
        assert_eq!(id(&frame(2, 1, 7)), id(&frame(2, 1, 7)));
        assert_ne!(id(&frame(2, 1, 7)), id(&frame(1, 2, 7)));
        assert_ne!(id(&frame(2, 1, 7)), id(&frame(2, 1, 8)));
    }
}
