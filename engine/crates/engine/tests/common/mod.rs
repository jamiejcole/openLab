// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

//! Helpers for persistence tests.

use std::fs::{self, File};
use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, UNIX_EPOCH};

use openlab_core::{MediaRef, Relink, Workspace, load_show, relink_command};
use openlab_engine::persist::AppDirs;
use tempfile::TempDir;

/// The v1 example show: has audio cues (one inside a group) and a workspace id.
pub fn example() -> Workspace {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/show/v1-example.openlab"
    ))
    .unwrap();
    load_show(&text).unwrap().workspace
}

/// Points every audio cue (in cue-list order) at the matching path in `paths`.
pub fn set_media(ws: &mut Workspace, paths: &[&str]) {
    let cues: Vec<_> = openlab_core::media_of_cues(ws)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert!(cues.len() >= paths.len(), "fixture has too few audio cues");
    let relinks: Vec<_> = cues
        .iter()
        .zip(paths)
        .map(|(cue, path)| Relink {
            cue: *cue,
            new: MediaRef::new(*path),
        })
        .collect();
    let command = relink_command(ws, &relinks);
    ws.apply(command).unwrap();
}

pub struct Env {
    pub root: TempDir,
    pub dirs: AppDirs,
}

/// A temp app-support folder and an empty temp show folder inside the same temp dir.
pub fn env() -> Env {
    let root = tempfile::tempdir().unwrap();
    let dirs = AppDirs::new(root.path().join("support"));
    fs::create_dir_all(root.path().join("show")).unwrap();
    Env { root, dirs }
}

impl Env {
    pub fn show_dir(&self) -> std::path::PathBuf {
        self.root.path().join("show")
    }

    pub fn show_path(&self) -> std::path::PathBuf {
        self.show_dir().join("My Show.openlab")
    }
}

/// Sets a file's modification time to `ms` after the Unix epoch.
pub fn set_mtime(path: &Path, ms: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_millis(ms))
        .unwrap();
}

/// Sorted file names in `dir`; empty if it does not exist.
pub fn names(dir: &Path) -> Vec<String> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Creates a one-byte file, and its folders.
pub fn touch(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"x").unwrap();
}

pub fn rights(view: bool, edit: bool, control: bool) -> openlab_core::OscRights {
    openlab_core::OscRights {
        view,
        edit,
        control,
    }
}

pub fn udp() -> openlab_engine::osc::Peer {
    openlab_engine::osc::Peer::Udp(std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 7)))
}

pub fn text(s: &str) -> rosc::OscType {
    rosc::OscType::String(s.into())
}

pub fn reload(path: &std::path::Path) -> openlab_core::Workspace {
    openlab_core::load_show(
        &openlab_engine::persist::read_text(path, openlab_core::MAX_SHOW_FILE_BYTES).unwrap(),
    )
    .unwrap()
    .workspace
}

pub fn renamed(name: &str) -> openlab_core::Workspace {
    let mut ws = example();
    ws.name = name.into();
    ws
}

/// The engine binary, built for the tests (with test-support).
pub const ENGINE: &str = env!("CARGO_BIN_EXE_openlab-engine");

/// A hang guard for waits on a spawned engine, not a timing assertion: generous for a slow
/// host, so an expected line that never comes fails the test instead of hanging it.
/// Starting beside another engine under ThreadSanitizer has taken over 30 s, where 2 s is usual.
pub const HANG: Duration = Duration::from_secs(120);
/// Most stderr lines read while waiting for one thing; an engine that never stops logging fails.
pub const MAX_LINES: usize = 10_000;

/// A spawned engine whose stderr lines arrive on a channel (read on a thread, so a wait is
/// bounded), killed and reaped on drop: a failed assertion does not leave it running.
pub struct Engine {
    pub child: Child,
    /// Its command line's options, to tell engines apart by.
    options: String,
    lines: mpsc::Receiver<String>,
    pub seen: Vec<String>,
}

impl Engine {
    /// Spawns `command` with stdin and stderr piped. No other engine a test starts meanwhile
    /// inherits the pipes: holding this one's stdin open, it would keep it running after [`Self`]
    /// closed it.
    pub fn spawn(command: &mut Command) -> Self {
        let options: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
        let options = options.join(" ");
        command.stdin(Stdio::piped()).stderr(Stdio::piped());
        let mut child = openlab_engine::platform::spawn::spawn(command).unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            options,
            lines,
            seen: Vec::new(),
        }
    }

    /// Reads stderr lines until one contains `want`; `false` when stderr ends first. Panics
    /// if neither happens within [`HANG`].
    pub fn wait_for(&mut self, want: &str) -> bool {
        // Silence for `HANG` is a hang, and so is an engine that never stops logging.
        for _ in 0..MAX_LINES {
            match self.lines.recv_timeout(HANG) {
                Ok(line) => {
                    let hit = line.contains(want);
                    self.seen.push(line);
                    if hit {
                        return true;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("no {want:?} within {HANG:?}: {:?}", self.seen)
                }
            }
        }
        panic!("no {want:?} in {MAX_LINES} lines: {:?}", self.seen)
    }

    /// Asks the engine to end gracefully (SIGTERM on macOS; stdin closing with
    /// `--watch-stdin` elsewhere) and returns its exit status, reading stderr to its end.
    /// Panics if it is still running after [`HANG`].
    pub fn stop(&mut self) -> ExitStatus {
        if cfg!(target_os = "macos") {
            let sent = Command::new("kill")
                .args(["-TERM", &self.child.id().to_string()])
                .status()
                .unwrap();
            assert!(sent.success());
        } else {
            drop(self.child.stdin.take());
        }
        self.exit_status()
    }

    /// Reads stderr to its end (the engine has exited, or is exiting) and reaps it. Panics if
    /// stderr is still open after [`HANG`].
    pub fn exit_status(&mut self) -> ExitStatus {
        for _ in 0..MAX_LINES {
            match self.lines.recv_timeout(HANG) {
                Ok(line) => self.seen.push(line),
                Err(mpsc::RecvTimeoutError::Disconnected) => return self.child.wait().unwrap(),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("still running after {HANG:?}: {:?}", self.seen)
                }
            }
        }
        panic!("still logging after {MAX_LINES} lines: {:?}", self.seen)
    }
}

impl Engine {
    /// How it is as a test fails, for the test's output: whether it runs, what its threads do, and
    /// what it logged last.
    #[allow(clippy::print_stdout)]
    fn tell(&mut self) {
        self.seen.extend(self.lines.try_iter());
        let state = match self.child.try_wait() {
            Ok(Some(status)) => format!("ended: {status}"),
            Ok(None) => format!("runs{}", threads_of(self.child.id())),
            Err(e) => e.to_string(),
        };
        println!("engine {}: {state}", self.options);
        for line in self.seen.iter().skip(self.seen.len().saturating_sub(12)) {
            println!("  {line}");
        }
    }
}

/// Each thread of a process with the state the system has it in: one that stands still for a tool's
/// sake (a sanitizer's) looks otherwise than one that waits. Linux alone tells.
fn threads_of(process: u32) -> String {
    let Ok(threads) = fs::read_dir(format!("/proc/{process}/task")) else {
        return String::new();
    };
    let told = threads.filter_map(|thread| {
        let status = fs::read_to_string(thread.ok()?.path().join("status")).ok()?;
        let of = |key| status.lines().find_map(|l| l.strip_prefix(key));
        Some(format!("{} {}", of("Name:")?.trim(), of("State:")?.trim()))
    });
    format!(": {}", told.collect::<Vec<_>>().join(", "))
}

impl Drop for Engine {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.tell();
        }
        // Already reaped after a clean stop: kill then fails harmlessly.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A loopback port the test holds for TCP, and for UDP too when `hold_udp`. Without it the UDP
/// side was bound and let go, so it is known free: on Windows a TCP port's UDP twin can be held for
/// another socket's exclusive use or reserved by the system.
pub struct TestPort {
    pub port: u16,
    pub tcp: std::net::TcpListener,
    pub udp: Option<std::net::UdpSocket>,
}

/// See [`TestPort`]. The first port tried is the system's choice; each later one is 101 on from
/// the one before, not the system's next choice: Windows hands out ports one after another and
/// reserves UDP ports in blocks of them (error 10013), so tries next to a refused port can all meet
/// the same block. The engine's default OSC ports are never given. Panics after 100 tries without
/// one.
pub fn test_port(hold_udp: bool) -> TestPort {
    let localhost = std::net::Ipv4Addr::LOCALHOST;
    let defaults = [
        openlab_core::DEFAULT_OSC_PORT,
        openlab_core::DEFAULT_OSC_TEXT_PORT,
    ];
    // 0 asks the system; a port it gave is then stepped from, within 1024..=65535.
    let mut port: u16 = 0;
    for _ in 0..100 {
        if let Ok(tcp) = std::net::TcpListener::bind((localhost, port))
            && let Ok(addr) = tcp.local_addr()
        {
            port = addr.port();
            if !defaults.contains(&port)
                && let Ok(udp) = std::net::UdpSocket::bind((localhost, port))
            {
                return TestPort {
                    port,
                    tcp,
                    udp: hold_udp.then_some(udp),
                };
            }
        }
        if port != 0 {
            let step = (u32::from(port).saturating_sub(1024) + 101) % (65536 - 1024) + 1024;
            port = u16::try_from(step).unwrap_or(1024);
        }
    }
    panic!("no loopback port free for both TCP and UDP within 100 tries");
}

/// A port the engine listens on: `listen` has it listen on the port it is given and says whether it
/// does, in the engine's words if not. A port let go by [`test_port`] can be another's before the
/// engine has it, so one already in use is passed over for another; any other reason fails.
pub fn port_listened_on(mut listen: impl FnMut(u16) -> Result<(), String>) -> u16 {
    for _ in 0..TRIES {
        let port = test_port(false).port;
        match listen(port) {
            Ok(()) => return port,
            Err(why) => assert!(why.contains(IN_USE), "{port}: {why}"),
        }
    }
    panic!("{TRIES} ports in a row were taken");
}

/// How many ports are tried before a test gives up, and what the engine says of one it cannot have.
pub const TRIES: u32 = 20;
pub const IN_USE: &str = "already in use";

/// What a [`cable`] does with what is sent over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cable {
    Plugged,
    /// Nothing arrives until it changes; nothing is lost.
    Stalled,
    /// As `Stalled`, but for what goes to the port: the other way nothing is read.
    Deaf,
    /// The next bytes to the port arrive twice.
    Repeats,
    /// Every connection is closed, and each new one at once.
    Cut,
}

/// A network between two computers: a loopback port whose connections go on to `port`. What it
/// carries is kept in the second.
pub async fn cable(
    port: u16,
) -> (
    u16,
    tokio::sync::watch::Sender<Cable>,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
) {
    use tokio::net::{TcpListener, TcpStream};
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let near = listener.local_addr().unwrap().port();
    let (state, now) = tokio::sync::watch::channel(Cable::Plugged);
    let carried = std::sync::Arc::<std::sync::Mutex<Vec<u8>>>::default();
    let (kept, set) = (std::sync::Arc::clone(&carried), state.clone());
    tokio::spawn(async move {
        while let Ok((here, _)) = listener.accept().await {
            if *now.borrow() == Cable::Cut {
                continue;
            }
            let Ok(there) = TcpStream::connect(("127.0.0.1", port)).await else {
                continue;
            };
            let ((from_here, to_here), (from_there, to_there)) =
                (here.into_split(), there.into_split());
            let mut cut = now.clone();
            let (there_way, here_way) = (
                carry(from_here, to_there, true, set.clone(), kept.clone()),
                carry(from_there, to_here, false, set.clone(), kept.clone()),
            );
            tokio::spawn(async move {
                tokio::select! {
                    () = there_way => {}
                    () = here_way => {}
                    _ = cut.wait_for(|c| *c == Cable::Cut) => {}
                }
            });
        }
    });
    (near, state, carried)
}

/// One direction of a [`cable`]; `out`: to the port.
async fn carry(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    out: bool,
    state: tokio::sync::watch::Sender<Cable>,
    kept: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut now = state.subscribe();
    let mut chunk = vec![0; 16 * 1024];
    loop {
        let moves = |c: &Cable| *c != Cable::Stalled && (out || *c != Cable::Deaf);
        if now.wait_for(moves).await.is_err() {
            return;
        }
        let Ok(n @ 1..) = from.read(&mut chunk).await else {
            return;
        };
        let bytes = chunk.get(..n).unwrap();
        if now.wait_for(moves).await.is_err() {
            return;
        }
        kept.lock().unwrap().extend_from_slice(bytes);
        let again = out
            && state.send_if_modified(|c| {
                let repeats = *c == Cable::Repeats;
                if repeats {
                    *c = Cable::Plugged;
                }
                repeats
            });
        for _ in 0..=usize::from(again) {
            if to.write_all(bytes).await.is_err() {
                return;
            }
        }
    }
}
