// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine process: where its `engine.json` is, whether it runs, starting and ending it.

use std::fs::{self, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde::Deserialize;

/// What the engine writes to `engine.json` (docs/protocol.md section 1); other fields are ignored.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct EngineInfo {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    /// The engine is shutting down: it is not attached to; the app waits for it to exit.
    #[serde(default)]
    pub stopping: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InfoError {
    /// No file: no engine is up (or none has written it yet).
    Missing,
    Unreadable(String),
}

/// More than any `engine.json` holds: a junk file is not read into memory.
const MAX_INFO_BYTES: u64 = 64 * 1024;

pub fn read_info(path: &Path) -> Result<EngineInfo, InfoError> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(InfoError::Missing),
        Err(e) => return Err(InfoError::Unreadable(e.to_string())),
    };
    if !meta.is_file() || meta.len() > MAX_INFO_BYTES {
        return Err(InfoError::Unreadable("not an engine file".to_owned()));
    }
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(InfoError::Missing),
        Err(e) => return Err(InfoError::Unreadable(e.to_string())),
    };
    serde_json::from_str(&text).map_err(|e| InfoError::Unreadable(e.to_string()))
}

/// Where the engine program is and how it is started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineLaunch {
    pub program: PathBuf,
    /// The folder that holds `openLab/`.
    pub app_support: PathBuf,
    /// Further arguments (the test engine's virtual device).
    pub arguments: Vec<String>,
    /// The engine's stdin is kept open and it ends with this process (`--watch-stdin`): the test
    /// engine only. The shipping engine plays on when the app goes away.
    pub ends_with_app: bool,
}

impl EngineLaunch {
    /// The shipping engine: the program beside this one, in the user's application folder.
    /// On Windows it is told this program, to start it again if it ends without a goodbye
    /// while the engine plays on. It may share shows and join others' under this computer's name
    /// (`--collaboration`); nothing listens until a show is shared. `None` when the system names
    /// neither.
    pub fn system() -> Option<Self> {
        let name = format!("openlab-engine{}", std::env::consts::EXE_SUFFIX);
        let exe = std::env::current_exe().ok();
        let beside = exe
            .as_ref()
            .and_then(|exe| exe.parent().map(|dir| dir.join(&name)));
        Some(Self {
            program: beside?,
            app_support: dirs::data_dir()?,
            arguments: relaunch_arguments(exe.as_deref())
                .into_iter()
                .chain(["--collaboration".to_owned(), computer_name()])
                .collect(),
            ends_with_app: false,
        })
    }

    pub fn info_path(&self) -> PathBuf {
        self.app_support.join("openLab").join("engine.json")
    }
}

/// What other computers call this one: the name Windows has for it. The engine puts right one
/// that others could not be shown.
fn computer_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "openLab".to_owned())
}

/// `--relaunch-app` and this program, on Windows. Elsewhere none: on macOS the app named by its
/// bundle is the Swift app's, and this one is only developed there. A path the engine could
/// not take whole (not Unicode) is left out, so the engine still starts.
fn relaunch_arguments(exe: Option<&Path>) -> Vec<String> {
    match exe.and_then(Path::to_str) {
        Some(exe) if cfg!(windows) => vec!["--relaunch-app".to_owned(), exe.to_owned()],
        _ => Vec::new(),
    }
}

/// What the supervisor needs of the system; a double stands in for it in the supervisor's tests.
pub trait Processes: Send {
    fn read_info(&mut self) -> Result<EngineInfo, InfoError>;
    /// Whether the engine with this process id still runs.
    fn is_engine(&mut self, pid: u32) -> bool;
    fn spawn(&mut self) -> io::Result<u32>;
    /// Ends the process at once. Only for an engine no connection has reached.
    fn end(&mut self, pid: u32);
}

pub struct SystemProcesses {
    launch: EngineLaunch,
    /// The engine this run started, while it lives. Dropping it does not end it.
    child: Option<Child>,
}

impl SystemProcesses {
    pub fn new(launch: EngineLaunch) -> Self {
        Self {
            launch,
            child: None,
        }
    }

    fn marker(&self, pid: u32) -> PathBuf {
        self.launch
            .app_support
            .join("openLab")
            .join("Running")
            .join(format!("running-{pid}.json"))
    }

    fn engine_lock(&self) -> PathBuf {
        self.launch.app_support.join("openLab").join("engine.lock")
    }

    fn child_alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

impl Processes for SystemProcesses {
    fn read_info(&mut self) -> Result<EngineInfo, InfoError> {
        read_info(&self.launch.info_path())
    }

    /// The engine holds an exclusive lock on its run marker for its whole life, and the system
    /// drops a lock when its process ends however it ends: so this needs no process list, and a
    /// reused process id is never taken for an engine.
    fn is_engine(&mut self, pid: u32) -> bool {
        if let Some(child) = &mut self.child
            && child.id() == pid
        {
            return match child.try_wait() {
                Ok(None) => true,
                _ => {
                    self.child = None;
                    false
                }
            };
        }
        match marker_lock(&self.marker(pid)) {
            Some(locked) => locked,
            // While this run's own engine lives the instance lock is its, so the engine the
            // marker names is gone; and trying the lock could refuse that engine as it starts.
            None if self.child_alive() => false,
            None => is_held(&self.engine_lock()),
        }
    }

    fn spawn(&mut self) -> io::Result<u32> {
        let mut command = Command::new(&self.launch.program);
        command
            .arg("--app-support")
            .arg(&self.launch.app_support)
            .args(&self.launch.arguments)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if self.launch.ends_with_app {
            command.arg("--watch-stdin").stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        detach(&mut command);
        let child = command.spawn()?;
        let pid = child.id();
        self.child = Some(child);
        Ok(pid)
    }

    fn end(&mut self, pid: u32) {
        if let Some(child) = &mut self.child
            && child.id() == pid
        {
            let _ = child.kill();
            return;
        }
        let mut command = if cfg!(windows) {
            let mut c = Command::new("taskkill");
            c.args(["/F", "/PID", &pid.to_string()]);
            c
        } else {
            let mut c = Command::new("kill");
            c.args(["-KILL", &pid.to_string()]);
            c
        };
        detach(&mut command);
        let _ = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// The engine outlives the app and opens no console window.
#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

/// The engine is a group of its own, so a Ctrl-C in the app's terminal does not reach it.
#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    command.process_group(0);
}

/// Whether the run marker at `path` is locked; `None` when it is there but cannot be looked at
/// or opened (a sharing violation from antivirus or backup software on Windows, its rights
/// changed), which says nothing of its engine. Only a missing marker, or one the lock can be
/// taken on, is a run that is over.
fn marker_lock(path: &Path) -> Option<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Some(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    }
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => Some(matches!(file.try_lock(), Err(TryLockError::WouldBlock))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// For a marker that says nothing: whether any engine holds the instance lock every engine
/// takes as the first act of its start and holds for its life. It is tried and let go at once.
/// Free (or missing: an engine makes it before anything else) is no engine, so a marker left
/// unopenable by an unclean end never keeps the show from starting. A lock that cannot be opened
/// or tried is taken for held: one taken for free is an alarm that the show stopped while it may
/// play on. Held by an engine other than this run's own is taken for this one; there is only ever one.
///
/// An engine starting in the instant this holds the lock is refused and exits; the supervisor
/// starts another.
fn is_held(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return false,
        // Not a file the engine could lock (it goes ahead without it), or not to be looked at.
        _ => return true,
    }
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => !matches!(file.try_lock(), Ok(())),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Held by every test that starts a process and every test that takes a lock back just
    /// after letting it go: a process started from this test binary holds a copy of every file
    /// open in it until it runs its program, and with it any lock on one.
    pub(crate) static STARTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn no_starts() -> std::sync::MutexGuard<'static, ()> {
        STARTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// On Windows the shipping engine is told to start this very program again after a crash;
    /// elsewhere not. Everywhere it may share and join shows, under this computer's name.
    #[test]
    fn the_shipping_engine_relaunches_this_program_on_windows_and_may_share_shows() {
        let mut launch = EngineLaunch::system().unwrap();
        let name = launch.arguments.pop().unwrap();
        assert!(!name.trim().is_empty());
        assert_eq!(launch.arguments.pop().as_deref(), Some("--collaboration"));
        let exe = std::env::current_exe().unwrap();
        if cfg!(windows) {
            assert_eq!(launch.arguments, ["--relaunch-app", exe.to_str().unwrap()]);
        } else {
            assert!(launch.arguments.is_empty(), "{:?}", launch.arguments);
        }
        assert!(
            launch
                .program
                .ends_with(format!("openlab-engine{}", std::env::consts::EXE_SUFFIX))
        );
    }

    #[test]
    fn an_engine_file_is_read_and_junk_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.json");
        assert_eq!(read_info(&path), Err(InfoError::Missing));
        fs::write(&path, r#"{"port":7,"token":"t","pid":9,"version":"x"}"#).unwrap();
        let info = read_info(&path).unwrap();
        assert_eq!((info.port, info.pid, info.stopping), (7, 9, false));
        for junk in ["", "{", r#"{"port":70000,"token":"t","pid":1}"#, "[]"] {
            fs::write(&path, junk).unwrap();
            assert!(matches!(read_info(&path), Err(InfoError::Unreadable(_))));
        }
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(matches!(read_info(&path), Err(InfoError::Unreadable(_))));
    }

    #[test]
    fn an_engine_runs_while_its_marker_is_locked() {
        let _starts = no_starts();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("running-1.json");
        assert_eq!(marker_lock(&path), Some(false));
        let held = fs::File::create(&path).unwrap();
        assert_eq!(marker_lock(&path), Some(false));
        held.lock().unwrap();
        assert_eq!(marker_lock(&path), Some(true));
        drop(held);
        assert_eq!(marker_lock(&path), Some(false));
    }

    /// `app_support` with `engine.json` naming `pid` and that pid's run marker, there but not
    /// to be opened (another program holds it, or its rights changed); the engine program is
    /// missing, so a start is seen as its alarm and nothing runs.
    fn unopenable_marker(pid: u32) -> (tempfile::TempDir, SystemProcesses) {
        let dir = tempfile::tempdir().unwrap();
        let running = dir.path().join("openLab").join("Running");
        fs::create_dir_all(&running).unwrap();
        fs::write(
            dir.path().join("openLab").join("engine.json"),
            format!(r#"{{"port":7,"token":"t","pid":{pid},"version":"x"}}"#),
        )
        .unwrap();
        let marker = running.join(format!("running-{pid}.json"));
        fs::write(&marker, "{}").unwrap();
        unopenable(&marker);
        assert!(
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&marker)
                .is_err()
        );
        let processes = SystemProcesses::new(EngineLaunch {
            program: dir.path().join("no-engine"),
            app_support: dir.path().to_path_buf(),
            arguments: Vec::new(),
            ends_with_app: false,
        });
        (dir, processes)
    }

    /// A marker that cannot be opened cannot say the engine is gone: while an engine holds the
    /// instance lock it is taken for a live one, never as a reason to tell the operator the
    /// show stopped and start another engine. So is a lock that cannot be opened either.
    #[test]
    #[cfg_attr(
        not(unix),
        ignore = "making a file unopenable here needs Unix permissions"
    )]
    fn a_marker_that_cannot_be_opened_is_a_live_engine() {
        let (dir, mut processes) = unopenable_marker(4242);
        let lock = dir.path().join("openLab").join("engine.lock");
        let held = fs::File::create(&lock).unwrap();
        held.lock().unwrap();
        assert!(processes.is_engine(4242));
        drop(held);
        unopenable(&lock);
        assert!(processes.is_engine(4242));
    }

    /// An engine that ended uncleanly and left its marker unopenable holds no instance lock: the
    /// app starts an engine instead of attaching to one that is not there for ever.
    #[test]
    #[cfg_attr(
        not(unix),
        ignore = "making a file unopenable here needs Unix permissions"
    )]
    fn a_marker_left_unopenable_by_an_unclean_end_starts_an_engine() {
        let _starts = no_starts();
        use crate::supervisor::{Alarm, CannotStart, Notice, Supervisor};
        let (dir, processes) = unopenable_marker(4242);
        let lock = dir.path().join("openLab").join("engine.lock");
        for lock_there in [true, false] {
            if lock_there {
                fs::write(&lock, "4242").unwrap();
            } else {
                fs::remove_file(&lock).unwrap();
            }
            let mut supervisor = Supervisor::new(SystemProcesses::new(processes.launch.clone()));
            supervisor.start(0.0);
            let notices = supervisor.take_notices();
            assert!(
                notices.contains(&Notice::Alarm(Alarm::CannotStart(CannotStart::Missing))),
                "lock there: {lock_there}: {notices:?}"
            );
            assert!(!supervisor.processes().is_engine(4242));
        }
    }

    /// While the engine this run started holds the instance lock, an engine named by a marker
    /// that cannot be opened is gone, not live: the restart after an unclean end raises no
    /// alarm, and the replacement's own start deadline still holds.
    #[test]
    #[cfg_attr(
        not(unix),
        ignore = "making a file unopenable here needs Unix permissions"
    )]
    fn a_marker_that_cannot_be_opened_is_gone_while_this_runs_own_engine_holds_the_lock() {
        let _starts = no_starts();
        let (dir, mut processes) = unopenable_marker(4242);
        let lock = dir.path().join("openLab").join("engine.lock");
        let held = fs::File::create(&lock).unwrap();
        held.lock().unwrap();
        processes.child = Some(Command::new("sleep").arg("30").spawn().unwrap());
        assert!(!processes.is_engine(4242));
        if let Some(mut child) = processes.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(processes.is_engine(4242));
    }

    #[cfg(unix)]
    fn unopenable(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }

    /// The test is ignored here; run anyway, the file stays openable and it fails.
    #[cfg(not(unix))]
    fn unopenable(_: &Path) {}
}
