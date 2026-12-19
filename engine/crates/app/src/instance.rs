// SPDX-License-Identifier: GPL-3.0-or-later

//! One app at a time: an instance started while another runs hands it the files it was given, and
//! exits. The first holds a lock on a file for as long as it lives and listens on a local port;
//! the port and a token only this user can read are in a file beside the lock.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::applog;
use crate::session::Waker;

const PATIENCE: Duration = Duration::from_secs(2);
const MAX_MESSAGE: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Address {
    port: u16,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct Message {
    token: String,
    paths: Vec<String>,
}

/// The first instance's hold. Dropping it lets another be the first.
pub struct Instance {
    _lock: Option<File>,
    pub handed: mpsc::Receiver<Vec<PathBuf>>,
}

pub enum Claim {
    First(Instance),
    /// Another runs and took the files.
    HandedOver,
    /// Another runs and does not answer.
    NoAnswer,
}

/// Becomes the first instance, or hands `paths` to it. `wake` is called when files come in later.
pub fn claim(app_support: &Path, paths: &[PathBuf], wake: Waker) -> Claim {
    let dir = app_support.join("openLab");
    let address = dir.join("windows-app.port.json");
    let lock = std::fs::create_dir_all(&dir).and_then(|()| {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("windows-app.lock"))
    });
    let lock = match lock.map(|file| (file.try_lock(), file)) {
        Ok((Ok(()), file)) => Some(file),
        Ok((Err(TryLockError::WouldBlock), _)) => {
            return match hand_over(&address, paths) {
                Ok(()) => Claim::HandedOver,
                Err(e) => {
                    applog::log(&format!("the running app did not take the files: {e}"));
                    Claim::NoAnswer
                }
            };
        }
        // Better two apps than none.
        Ok((Err(TryLockError::Error(e)), _)) | Err(e) => {
            applog::log(&format!("no lock for this app: {e}"));
            None
        }
    };
    let (send, handed) = mpsc::channel();
    if lock.is_some()
        && let Err(e) = listen(&address, send, wake)
    {
        applog::log(&format!("files opened later will not reach this app: {e}"));
    }
    Claim::First(Instance {
        _lock: lock,
        handed,
    })
}

fn listen(address: &Path, send: mpsc::Sender<Vec<PathBuf>>, wake: Waker) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let token = Uuid::new_v4().to_string();
    let here = Address {
        port: listener.local_addr()?.port(),
        token: token.clone(),
    };
    let temp = address.with_extension("tmp");
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(&temp)?
        .write_all(&serde_json::to_vec(&here)?)?;
    std::fs::rename(&temp, address)?;
    std::thread::Builder::new()
        .name("files from other instances".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    // Not a tight loop while the system refuses.
                    std::thread::sleep(PATIENCE);
                    continue;
                };
                match receive(stream, &token) {
                    Ok(paths) => {
                        if send.send(paths).is_err() {
                            return;
                        }
                        wake();
                    }
                    Err(e) => applog::log(&format!("a message to this app was not read: {e}")),
                }
            }
        })?;
    Ok(())
}

fn receive(mut stream: TcpStream, token: &str) -> io::Result<Vec<PathBuf>> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut line = String::new();
    BufReader::new(&stream)
        .take(MAX_MESSAGE)
        .read_line(&mut line)?;
    let message: Message = serde_json::from_str(&line)?;
    if message.token != token {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "wrong token",
        ));
    }
    stream.write_all(b"ok\n")?;
    Ok(message.paths.into_iter().map(PathBuf::from).collect())
}

fn hand_over(address: &Path, paths: &[PathBuf]) -> io::Result<()> {
    let address: Address = serde_json::from_slice(&std::fs::read(address)?)?;
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, address.port));
    let mut stream = TcpStream::connect_timeout(&to, PATIENCE)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let message = Message {
        token: address.token,
        paths: paths
            .iter()
            .filter_map(|p| p.to_str().map(str::to_owned))
            .collect(),
    };
    let mut bytes = serde_json::to_vec(&message)?;
    bytes.push(b'\n');
    stream.write_all(&bytes)?;
    let mut answer = [0; 2];
    stream.read_exact(&mut answer)?;
    if &answer == b"ok" {
        Ok(())
    } else {
        Err(io::Error::other("the running app refused"))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_second_instance_hands_its_files_to_the_first() {
        let _starts = crate::processes::tests::no_starts();
        let dir = tempfile::tempdir().unwrap();
        let none: Waker = Arc::new(|| {});
        let (woke, woken) = mpsc::channel();
        let wake: Waker = Arc::new(move || {
            let _ = woke.send(());
        });
        let Claim::First(first) = claim(dir.path(), &[], wake) else {
            panic!("not the first");
        };
        let show = PathBuf::from("C:\\Shows\\\u{00dc}bung \u{6f14}\u{5287}.openlab");
        let second = claim(dir.path(), std::slice::from_ref(&show), none.clone());
        assert!(matches!(second, Claim::HandedOver));
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(first.handed.try_recv().unwrap(), [show]);

        drop(first);
        assert!(matches!(claim(dir.path(), &[], none), Claim::First(_)));
    }
}
