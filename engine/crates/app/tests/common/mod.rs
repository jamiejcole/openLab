// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    dead_code
)]

//! The real engine on its stepped virtual device, and the app's client on it. Device time moves
//! only by [`Rig::advance`]; waiting is for messages, never for a clock.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use eframe::egui::{self, Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, Theme};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::client::{Answer, Call, Client, ClientEvent, DocKey, Failure};
use openlab_app::cues::Field;
use openlab_app::prefs::Prefs;
use openlab_app::processes::EngineLaunch;
use openlab_app::recent_check::Reach;
use openlab_app::session::{Session, Waker};
use openlab_app::store::Store;
use openlab_app::strings;
use openlab_app::supervisor::Link;
use openlab_app::ui::actions::Action;
use openlab_app::ui::files::{Picker, Wanted};
use openlab_app::ui::window::Window;
use openlab_app::ui::{self, App, Setup};
use openlab_core::protocol::{LogEntry, Request, ResultData, TransportAction};
use openlab_core::{
    Command, ContinueMode, Cue, CueColor, CueId, CueKind, CueListId, DuckOthers, FadeAndStopOthers,
    Position, SecondTrigger, Triggers,
};

pub const RATE: u64 = 48_000;
/// How the engine's log record of an advance that did not render its frames begins.
const GAVE_UP: &str = "a stepped request gave up";

/// One wait for a message, and how many may pass with none before a test has hung.
const WAIT: Duration = Duration::from_millis(20);
const WAITS: u32 = 1_500;
/// How many frames a wait for something on the screen may draw in all.
const TURNS: u32 = 1_500;

/// The test-support engine beside the test's own build.
pub fn engine_program() -> PathBuf {
    let test = std::env::current_exe().unwrap();
    let engine = test
        .ancestors()
        .nth(2)
        .unwrap()
        .join(format!("openlab-engine{}", std::env::consts::EXE_SUFFIX));
    assert!(
        engine.exists(),
        "{} is missing: run `cargo build -p openlab-engine --features test-support`",
        engine.display()
    );
    engine
}

pub fn launch(app_support: &Path) -> EngineLaunch {
    EngineLaunch {
        program: engine_program(),
        app_support: app_support.to_owned(),
        arguments: vec![
            "--virtual-device".into(),
            "stepped".into(),
            "--virtual-clock".into(),
            ahead(app_support).to_string_lossy().into_owned(),
        ],
        ends_with_app: true,
    }
}

/// The file of the milliseconds that the app and its engine in `app_support` are ahead of the computer's
/// steady clock; none: they go by that.
fn ahead(app_support: &Path) -> PathBuf {
    app_support.join("ahead")
}

/// As [`launch`], for an engine that may share its shows and join others' as the computer `name`:
/// over the loopback alone, on a port the system picks.
pub fn launch_as(name: &str, app_support: &Path) -> EngineLaunch {
    launch_on(name, app_support, 0)
}

/// As [`launch_as`] on this port, which one started again after a crash has too.
pub fn launch_on(name: &str, app_support: &Path, port: u16) -> EngineLaunch {
    let mut launch = launch(app_support);
    let port = port.to_string();
    let more = ["--collaboration", name, "--collaboration-port", &port];
    launch.arguments.extend(more.map(String::from));
    launch
}

/// As [`launch_as`], and the engine finds shows on the network: the loopback alone, on the UDP
/// port that the computers of one test share.
pub fn launch_finding(name: &str, app_support: &Path, port: u16) -> EngineLaunch {
    let mut launch = launch_as(name, app_support);
    let more = ["--collaboration-finder".to_owned(), port.to_string()];
    launch.arguments.extend(more);
    launch
}

/// As [`launch_as`], beside a stage host that shows nothing but reads the files of
/// [`picture_file`]: a script, where none can be built. Each small picture it makes for a joined
/// computer is a line of `starts` in `app_support`.
#[cfg(unix)]
pub fn launch_with_pictures(name: &str, app_support: &Path) -> EngineLaunch {
    use std::os::unix::fs::PermissionsExt as _;
    let mut launch = launch_as(name, app_support);
    let programs = app_support.join("programs");
    std::fs::create_dir(&programs).unwrap();
    let engine = programs.join("openlab-engine");
    // The engine starts the stage host that is beside it.
    if std::fs::hard_link(&launch.program, &engine).is_err() {
        std::fs::copy(&launch.program, &engine).unwrap();
    }
    launch.program = engine;
    let script = format!(
        r#"#!/bin/sh
case "$1" in
--probe)
  if [ -f "$2" ]; then head -n 1 "$2"; else echo '{{"type":"missing"}}'; fi ;;
--frame)
  if [ "$4" = 320 ]; then echo "$3" >> '{starts}'; fi
  tail -n +2 "$3" ;;
*)
  echo '{{"type":"hello","version":{version},"pid":1,"video":false}}'
  while read -r line; do
    case "$line" in
    '{{"type":"ping"'*) echo "$line" | sed 's/ping/pong/' ;;
    '{{"type":"quit"'*) exit ;;
    esac
  done ;;
esac
"#,
        starts = app_support.join("starts").display(),
        version = openlab_core::stage_link::LINK_VERSION,
    );
    let host = programs.join("openlab-stage");
    std::fs::write(&host, script).unwrap();
    std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o755)).unwrap();
    let displays = ["--virtual-displays", "none"];
    launch.arguments.extend(displays.map(String::from));
    launch
}

/// A file the stage host of [`launch_with_pictures`] reads: what it is, then its small picture.
#[cfg(unix)]
pub fn picture_file(
    path: &Path,
    report: &openlab_core::video_probe::ProbeReport,
    picture: &openlab_core::first_frame::FirstFrame,
) {
    let mut bytes = report.to_line().unwrap().into_bytes();
    bytes.push(b'\n');
    bytes.extend(picture.to_bytes());
    // Whole at once: nobody reads half of it.
    let made = path.with_extension("made");
    std::fs::write(&made, bytes).unwrap();
    std::fs::rename(made, path).unwrap();
}

/// How long an engine told to end is waited for: a bound on a hang, never a timing a test relies on.
const ENGINE_END: Duration = Duration::from_secs(60);

/// Waits, when dropped, until the engine of this app-support folder has ended. The engine holds its
/// lock for as long as it lives and writes in the folder until then, so a folder removed under it
/// stays behind or comes back. Declared before the folder, so it is dropped first.
pub struct EngineEnded(pub PathBuf);

impl Drop for EngineEnded {
    fn drop(&mut self) {
        let lock = self.0.join("openLab").join("engine.lock");
        let Ok(file) = std::fs::File::options().read(true).write(true).open(lock) else {
            return;
        };
        let (ended, waited) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = file.lock();
            let _ = ended.send(());
        });
        let _ = waited.recv_timeout(ENGINE_END);
    }
}

/// Fails the test that leaves its folder behind. Declared after the folder, so it is dropped
/// after it.
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        // Not on Windows, where another program's look at a file can keep it, nor while a failed
        // test unwinds, where a second panic would abort the run.
        if cfg!(unix) && !std::thread::panicking() {
            assert!(
                !self.0.exists(),
                "the test left {} behind",
                self.0.display()
            );
        }
    }
}

pub struct Rig {
    pub client: Client,
    pub events: Vec<ClientEvent>,
    woken: mpsc::Receiver<()>,
    /// Waits that passed with no message: the client's clock.
    waited: u32,
    ended: EngineEnded,
    pub dir: tempfile::TempDir,
    removed: Removed,
}

impl Rig {
    /// Starts an engine and waits until it answers.
    pub fn new() -> Self {
        Self::in_dir(tempfile::tempdir().unwrap())
    }

    pub fn in_dir(dir: tempfile::TempDir) -> Self {
        let mut rig = Self::starting(launch(dir.path()), dir);
        rig.until("the engine answers", |r| r.client.is_connected());
        rig
    }

    pub fn starting(launch: EngineLaunch, dir: tempfile::TempDir) -> Self {
        let ended = EngineEnded(dir.path().to_owned());
        let removed = Removed(dir.path().to_owned());
        let (wake, woken) = mpsc::channel();
        let session = Session::start(
            launch,
            std::sync::Arc::new(move || {
                let _ = wake.send(());
            }),
        )
        .unwrap();
        Self {
            ended,
            dir,
            removed,
            client: Client::new(session),
            events: Vec::new(),
            woken,
            waited: 0,
        }
    }

    pub fn pump(&mut self) {
        self.client
            .pump(f64::from(self.waited) * WAIT.as_secs_f64());
        self.events.extend(self.client.take_events());
    }

    /// Takes in messages until `done`.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let end = self.waited + WAITS;
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(self.waited < end, "never came: {what}");
            if self.woken.recv_timeout(WAIT).is_err() {
                self.waited += 1;
            }
        }
    }

    pub fn answer(&mut self, call: &Call) -> Answer {
        let mut answer = None;
        self.until("the answer", |_| {
            answer = call.take();
            answer.is_some()
        });
        answer.unwrap()
    }

    /// Moves device time on.
    pub fn advance(&mut self, seconds: f64) {
        let frames = (seconds * RATE as f64) as u64;
        let call = self.client.app_request(Request::Advance { frames });
        self.answer(&call).unwrap();
    }

    /// As [`Rig::until`], for what the engine's document worker does: a stepped engine takes that
    /// in only as time is asked to move. A workspace's request has a connection of its own, so
    /// advances on the app's can be answered before the engine has read it, however many: each
    /// is asked only once no message has come for a wait.
    pub fn until_worked(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let end = self.waited + WAITS;
        let (mut came, mut idle) = (false, true);
        loop {
            self.pump();
            came = came || done(self);
            if came && idle {
                return;
            }
            assert!(self.waited < end, "never came: {what}");
            if self.woken.recv_timeout(WAIT).is_err() {
                self.waited += 1;
                let call = self.client.app_request(Request::Advance { frames: 0 });
                // Not answered in time, or refused: the engine is still at the one before.
                idle = self.answer(&call).is_ok();
            }
        }
    }

    /// Moves the engine on, taking in none of its messages, until `done`: what it does meanwhile
    /// the app learns only from the next message it looks at.
    pub fn until_unseen(&mut self, what: &str, done: impl Fn() -> bool) {
        let end = self.waited + WAITS;
        while !done() {
            assert!(self.waited < end, "never came: {what}");
            self.client.app_request(Request::Advance { frames: 0 });
            if self.woken.recv_timeout(WAIT).is_err() {
                self.waited += 1;
            }
        }
    }

    /// The answer to a request that the engine's document worker answers.
    pub fn worked(&mut self, call: &Call) -> Answer {
        let mut answer = None;
        self.until_worked("the document worker's answer", |_| {
            answer = call.take();
            answer.is_some()
        });
        answer.unwrap()
    }

    /// Opens an untitled workspace and waits for its window's state.
    pub fn new_workspace(&mut self) -> DocKey {
        let call = self.client.new_workspace();
        self.opened(&call)
    }

    pub fn opened(&mut self, call: &Call) -> DocKey {
        let body = self.worked(call).unwrap();
        assert!(matches!(body.data, Some(ResultData::Opened { .. })));
        let before = self.client.docs().len();
        self.until("the workspace", |r| {
            r.client.docs().len() == r.client_listed().max(before).max(1)
        });
        self.client.docs().last().unwrap().key
    }

    fn client_listed(&self) -> usize {
        self.client.listed()
    }

    pub fn store(&self, doc: DocKey) -> &Store {
        &self.client.doc(doc).unwrap().store
    }

    pub fn list(&self, doc: DocKey) -> CueListId {
        self.store(doc).workspace().cue_lists[0].id
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.client.end(true);
    }
}

/// A request without an answer yet: where it goes, and whether the app has given it up.
type Late = (
    mpsc::Sender<Result<Vec<u8>, String>>,
    Arc<std::sync::atomic::AtomicBool>,
);

/// The list of releases as a test has it: nothing goes online. An app that asks while the test has given no
/// answer fails the test.
#[derive(Default)]
pub struct ReleaseList {
    /// What each request is given, in turn; `None` leaves it without an answer.
    pub answers: VecDeque<Option<Result<Vec<u8>, String>>>,
    /// How often it was asked.
    pub asked: usize,
    /// The day it is.
    pub day: u64,
    /// The pages opened in the browser.
    pub opened: Vec<String>,
    /// Requests without an answer yet, oldest first.
    late: Vec<Late>,
}

impl ReleaseList {
    /// Answers the next request with these tags, the newest first as the list has them.
    pub fn next(&mut self, tags: &[&str]) {
        self.answers.push_back(Some(Ok(releases(tags))));
    }

    /// Answers the last request that was left without one. False when the app has given it up.
    pub fn answer_late(&mut self, tags: &[&str]) -> bool {
        let (tell, stop) = self.late.pop().expect("a request without an answer");
        let _ = tell.send(Ok(releases(tags)));
        !stop.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The list of these releases as it is answered.
pub fn releases(tags: &[&str]) -> Vec<u8> {
    let one = |tag: &&str| {
        let early = tag.contains('-');
        serde_json::json!({"tag_name": tag, "draft": false, "prerelease": early})
    };
    serde_json::to_vec(&tags.iter().map(one).collect::<Vec<_>>()).unwrap()
}

struct StandIn(Rc<RefCell<ReleaseList>>);

impl openlab_app::updates::Releases for StandIn {
    fn ask(&mut self, _wake: openlab_app::session::Waker) -> openlab_app::updates::Asked {
        let mut list = self.0.borrow_mut();
        list.asked += 1;
        let (tell, answer) = mpsc::channel();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let next = list.answers.pop_front();
        match next.expect("the app asked for the list of releases, and this test has none") {
            Some(given) => tell.send(given).unwrap(),
            None => list.late.push((tell, Arc::clone(&stop))),
        }
        openlab_app::updates::Asked { answer, stop }
    }
}

/// The app as its user has it: its window drawn headless, pressed and typed into, over the real
/// engine. Nothing in it waits for a clock: [`Screen::until`] for messages, [`Screen::advance`]
/// for device time.
pub struct Screen {
    pub h: Harness<'static, App>,
    ended: EngineEnded,
    pub dir: tempfile::TempDir,
    removed: Removed,
    /// What the file dialogs answer, in turn; a dialog with nothing here is cancelled, and one
    /// given an empty path stays up.
    pub picks: Rc<RefCell<VecDeque<PathBuf>>>,
    pub releases: Rc<RefCell<ReleaseList>>,
    abandoned: bool,
    woken: mpsc::Receiver<()>,
    handed: mpsc::Sender<Vec<PathBuf>>,
    /// The clipboard, as the system keeps it.
    pub clipboard: String,
    /// The size the screen is kept at: the app asks the system for other sizes as its window
    /// changes from the launcher to a workspace, which a picture of it must not follow.
    size: egui::Vec2,
    /// What the app asked the system's first window to do, in order.
    pub commands: Vec<egui::ViewportCommand>,
    /// Frames of device time asked for by every advance so far: a stepped engine renders only
    /// those, so its show time must have reached them.
    pub asked: u64,
}

pub struct Look {
    pub size: [f32; 2],
    pub theme: Theme,
    /// Draw with the graphics processor, for pictures of the window.
    pub pictures: bool,
    /// Pixels per point, as a display's scale: 2 draws as a Retina or 200% screen does.
    pub scale: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            size: [1280.0, 800.0],
            theme: Theme::Dark,
            pictures: false,
            scale: 1.0,
        }
    }
}

/// An OSC message without arguments, sent to `port` of this computer.
pub fn send_osc((socket, port): &(std::net::UdpSocket, u16), address: &str) {
    let mut packet = address.as_bytes().to_vec();
    packet.resize((packet.len() / 4 + 1) * 4, 0);
    packet.extend_from_slice(b",\0\0\0");
    socket.send_to(&packet, ("127.0.0.1", *port)).unwrap();
}

impl Screen {
    /// The app with its engine answering and no workspace open.
    pub fn new() -> Self {
        Self::with(Look::default(), tempfile::tempdir().unwrap())
    }

    /// The app with a new workspace open.
    pub fn workspace() -> Self {
        let mut screen = Self::new();
        screen.click("New Workspace");
        screen.until("the new workspace", |s| !s.h.state().windows().is_empty());
        screen
    }

    /// The app with a new workspace open and the stage host up, showing on a display that is only
    /// drawn in memory, V1.
    pub fn workspace_with_display() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut launch = launch(dir.path());
        launch
            .arguments
            .extend(["--virtual-displays".into(), "V1:1920x1080".into()]);
        let mut screen = Self::starting(launch, Look::default(), dir);
        // Asking for the displays starts the host; on a loaded machine it is up only after the
        // engine answers.
        screen.until("the stage host lists V1", |s| {
            let body = s.request(Request::ListDisplays).unwrap();
            matches!(
                body.data,
                Some(ResultData::Displays { displays, .. }) if displays.iter().any(|d| d.id == "V1")
            )
        });
        screen.click("New Workspace");
        screen.until("the new workspace", |s| !s.h.state().windows().is_empty());
        screen
    }

    pub fn with(look: Look, dir: tempfile::TempDir) -> Self {
        Self::starting(launch(dir.path()), look, dir)
    }

    pub fn starting(launch: EngineLaunch, look: Look, dir: tempfile::TempDir) -> Self {
        let (wake, woken) = mpsc::channel();
        let wake = Arc::new(move || {
            let _ = wake.send(());
        });
        let engine = launch.program.clone();
        let ended = EngineEnded(dir.path().to_owned());
        let removed = Removed(dir.path().to_owned());
        let session = Session::start(launch, wake.clone()).unwrap();
        let picks: Rc<RefCell<VecDeque<PathBuf>>> = Rc::default();
        let (handed, from_others) = mpsc::channel();
        let mut builder = Harness::builder()
            .with_size(look.size)
            .with_pixels_per_point(look.scale)
            .with_theme(look.theme)
            .with_step_dt(1.0 / 60.0)
            .with_os(egui::os::OperatingSystem::Windows);
        if look.pictures {
            // No pointer in a picture: the Mac's pictures of its window have none.
            builder = builder.wgpu().with_render_cursor(false);
        }
        let prefs = Prefs::load(dir.path());
        let ahead = ahead(dir.path());
        let chosen = picks.clone();
        let releases: Rc<RefCell<ReleaseList>> = Rc::default();
        let (day, opened, list) = (releases.clone(), releases.clone(), releases.clone());
        let h = builder.build_eframe(move |cc| {
            assert!(ui::theme::install(&cc.egui_ctx), "no font on this machine");
            cc.egui_ctx.set_theme(look.theme);
            ui::first_frames::set_host(&cc.egui_ctx, &engine);
            App::new(Setup {
                clock: Box::new(move || {
                    let text = std::fs::read_to_string(&ahead).unwrap_or_default();
                    Some(openlab_adapters::steady_ms()? + text.parse().unwrap_or(0))
                }),
                client: Client::new(session),
                prefs,
                picker: picker(chosen),
                wake,
                open: Vec::new(),
                updates: openlab_app::updates::World {
                    releases: Box::new(StandIn(list)),
                    day: Box::new(move || day.borrow().day),
                    open: Box::new(move |page| {
                        opened.borrow_mut().opened.push(page.to_owned());
                        Ok(())
                    }),
                    own: "0.1.0".into(),
                },
                handed: Some(from_others),
            })
        });
        let mut screen = Self {
            h,
            ended,
            dir,
            removed,
            picks,
            releases,
            abandoned: false,
            woken,
            handed,
            clipboard: String::new(),
            size: egui::vec2(look.size[0], look.size[1]),
            commands: Vec::new(),
            asked: 0,
        };
        screen.until("the engine answers", |s| s.h.state().client.is_connected());
        screen
    }

    /// One frame, with what the system does for the app after it.
    pub fn frame(&mut self) {
        self.h.step();
        let asked: Vec<egui::ViewportCommand> = self
            .h
            .output()
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|out| out.commands.clone())
            .unwrap_or_default();
        if asked
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::InnerSize(_)))
        {
            self.h.set_size(self.size);
        }
        self.commands.extend(asked);
        for command in &self.h.output().platform_output.commands {
            if let OutputCommand::CopyText(text) = command {
                self.clipboard.clone_from(text);
            }
        }
    }

    /// Waits, drawing no frame, until `done` and then until the connection has said everything
    /// it has to say (no new message for `QUIET` waits): what the engine and the connection do
    /// meanwhile queues up, and the next frame takes it all in at once.
    pub fn wait_unframed(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        const QUIET: u32 = 10;
        let (mut waited, mut quiet) = (0, 0);
        while !done(self) || quiet < QUIET {
            assert!(waited < WAITS, "never came: {what}");
            if self.woken.recv_timeout(WAIT).is_err() {
                waited += 1;
                quiet += 1;
            } else {
                quiet = 0;
            }
        }
    }

    /// Draws frames, taking in messages, until `done`.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let (mut waited, mut turns) = (0, 0);
        loop {
            self.frame();
            if done(self) {
                // What was drawn is what is now so.
                self.frame();
                self.frame();
                return;
            }
            // The engine's own news can keep coming while what is waited for does not.
            turns += 1;
            assert!(
                waited < WAITS && turns < TURNS,
                "never came: {what} ({waited} waits, {turns} turns, {} unanswered)",
                self.h.state().client.waiting()
            );
            if !self.wait() {
                waited += 1;
            }
        }
    }

    /// Until the engine has answered that the stages stand back (`back`), or that they cover again.
    pub fn until_stages(&mut self, back: bool) {
        let what = if back {
            "they stand back"
        } else {
            "they cover"
        };
        self.until(what, |s| s.h.state().stages_stand_back() == Some(back));
    }

    /// As [`Screen::until`], while the engine moves device time: `done` is also told whether the
    /// last wait passed with no message. What the engine says meanwhile is that it gets on, the
    /// more of it the slower the machine, and it ends with the frames asked for: so waits with no
    /// message count, and turns only far past any advance, for news that never ends.
    fn until_stepped(&mut self, what: &str, mut done: impl FnMut(&mut Self, bool) -> bool) {
        let (mut waited, mut turns, mut quiet) = (0, 0, false);
        loop {
            self.frame();
            if done(self, quiet) {
                self.frame();
                self.frame();
                return;
            }
            turns += 1;
            let goes_on = waited < WAITS && turns < 50 * TURNS;
            assert!(
                goes_on,
                "never came: {what} ({waited} waits, {turns} turns)"
            );
            quiet = self.woken.recv_timeout(WAIT).is_err();
            waited += u32::from(quiet);
        }
    }

    /// Waits a moment for a message; false when none came.
    pub fn wait(&mut self) -> bool {
        if self.woken.recv_timeout(WAIT).is_ok() {
            return true;
        }
        // The document worker's answers are taken in only as device time is asked to move.
        if self.h.state().client.is_connected() {
            let frames = 0;
            self.h
                .state_mut()
                .client
                .app_request(Request::Advance { frames });
        }
        false
    }

    /// The override switches are grey until the engine has said how they are.
    pub fn overrides_known(&mut self) {
        self.until("the engine's first status", |s| {
            s.advance(0.3);
            s.store().status.is_some()
        });
        self.settle();
    }

    /// An app-scope request, and its answer.
    pub fn request(&mut self, request: Request) -> Answer {
        let call = self.h.state_mut().client.app_request(request);
        let mut answer = None;
        self.until("the answer", |_| {
            answer = call.take();
            answer.is_some()
        });
        answer.unwrap()
    }

    /// A virtual MIDI device is plugged in, and the workspace has heard of it.
    pub fn plug(&mut self, name: &str, output: bool) {
        let name = name.to_owned();
        let asked = Request::MidiPlug {
            name: name.clone(),
            output,
        };
        self.request(asked).unwrap();
        self.until("the app lists the device", |s| {
            s.h.state().client.docs().iter().all(|d| {
                d.store
                    .midi_devices
                    .as_ref()
                    .is_some_and(|l| (if output { &l.outputs } else { &l.inputs }).contains(&name))
            })
        });
    }

    pub fn unplug(&mut self, name: &str) {
        let asked = Request::MidiUnplug {
            name: name.to_owned(),
        };
        self.request(asked).unwrap();
        self.until("the app no longer lists the device", |s| {
            s.h.state().client.docs().iter().all(|d| {
                d.store
                    .midi_devices
                    .as_ref()
                    .is_none_or(|l| !l.outputs.iter().chain(&l.inputs).any(|n| n == name))
            })
        });
    }

    /// The input device `device` sends `bytes`, as soon as the engine has it open.
    pub fn play(&mut self, device: &str, bytes: &[u8]) {
        let mut tries = 0;
        self.until("the engine took the message", |s| {
            let asked = Request::MidiPlay {
                device: device.to_owned(),
                bytes: bytes.to_vec(),
            };
            if s.request(asked).is_ok() {
                return true;
            }
            tries += 1;
            assert!(tries < 400, "the input never opened");
            false
        });
        self.settle();
    }

    /// MIDI timecode from the open virtual input `device` for `seconds` of device time, from the
    /// label `from` at `format` (its rate bits say so): a full-frame message first when `full`,
    /// then quarter frames, device time moving a frame between each four (the engine dates MTC
    /// when it takes it). Each set of eight pieces spans two frames and names the frame it began
    /// on.
    pub fn mtc(
        &mut self,
        device: &str,
        from: &str,
        format: openlab_core::TimecodeFormat,
        seconds: f64,
        full: bool,
    ) {
        use openlab_core::TimecodeFormat as F;
        let rate = format.labels();
        let start = rate.parse(from).expect("a label at the rate");
        let bits: u8 = match format {
            F::Fps24 => 0,
            F::Fps25 => 1,
            F::Fps30Df => 2,
            F::Fps30Nd => 3,
        };
        let parts = |frame: u32| {
            let (h, m, s, f) = rate.fields(frame);
            [h, m, s, f].map(|v| u8::try_from(v).unwrap())
        };
        // The first message waits for the engine to open the input; the rest go straight on.
        if full {
            let [h, m, s, f] = parts(start);
            self.play(
                device,
                &[0xF0, 0x7F, 0x7F, 0x01, 0x01, h | (bits << 5), m, s, f, 0xF7],
            );
        }
        let frame_seconds = 1.0 / format.real_time_fps();
        let quarters = (seconds / frame_seconds * 4.0) as u32;
        for sent in 0..quarters {
            let [h, m, s, f] = parts(start + sent / 8 * 2);
            let nibbles = [
                f & 0xF,
                f >> 4,
                s & 0xF,
                s >> 4,
                m & 0xF,
                m >> 4,
                h & 0xF,
                (h >> 4) | (bits << 1),
            ];
            let piece = (sent % 8) as u8;
            let bytes = vec![0xF1, (piece << 4) | nibbles[usize::from(piece)]];
            if sent == 0 && !full {
                self.play(device, &bytes);
            } else {
                let asked = Request::MidiPlay {
                    device: device.to_owned(),
                    bytes,
                };
                self.request(asked).unwrap();
            }
            if (sent + 1) % 4 == 0 {
                self.advance(frame_seconds);
            }
        }
        self.settle();
    }

    /// What the virtual outputs were sent since the last look: device and bytes.
    pub fn sent(&mut self) -> Vec<(String, Vec<u8>)> {
        match self.request(Request::MidiSent).unwrap().data {
            Some(ResultData::MidiSent { messages }) => {
                messages.into_iter().map(|m| (m.device, m.bytes)).collect()
            }
            other => panic!("not a midi_sent answer: {other:?}"),
        }
    }

    /// Moves device time on, and takes in what came of it.
    pub fn advance(&mut self, seconds: f64) {
        // A zero advance `until` sent while waiting may still be under way, and the engine
        // refuses a second advance meanwhile: on a slow machine it is.
        if self.h.state().client.waiting() > 0 {
            self.settle();
        }
        let engine = self.engine_pid();
        let frames = (seconds * RATE as f64) as u64;
        self.asked += frames;
        let client = &mut self.h.state_mut().client;
        let call = client.app_request(Request::Advance { frames });
        let mut timed_out = false;
        self.until_stepped("device time moves", |_, _| match call.take() {
            Some(Err(Failure::Timeout)) => {
                timed_out = true;
                true
            }
            Some(answer) => {
                answer.unwrap();
                true
            }
            None => false,
        });
        if timed_out {
            self.slow_advance_ended(engine);
        }
        // Runtime changes sent with the answer are behind it on their own connection.
        self.settle();
    }

    /// Moves device time on without waiting for the answer: the frames after it take in what
    /// came of it, one at a time. Asks nothing while an answer is still awaited.
    pub fn nudge(&mut self, seconds: f64) {
        if self.h.state().client.waiting() > 0 {
            return;
        }
        let frames = (seconds * RATE as f64) as u64;
        self.asked += frames;
        let _ = self
            .h
            .state_mut()
            .client
            .app_request(Request::Advance { frames });
    }

    /// An advance whose answer came too late: it has ended, on the engine that was asked, and
    /// rendered every frame.
    pub fn slow_advance_ended(&mut self, engine: Option<u32>) {
        self.slow_advance_done(engine);
        self.assert_device_reached_asked(engine);
    }

    /// The process of the engine the app is connected to.
    pub fn engine_pid(&self) -> Option<u32> {
        match self.h.state().client.link() {
            Link::Connected(engine) => Some(engine.pid),
            _ => None,
        }
    }

    /// The app is connected to another engine than `old`, and its windows are bound to it. Being
    /// connected is not enough after an engine's end: the app may not have noticed that yet.
    pub fn has_engine_after(&self, old: Option<u32>) -> bool {
        let now = self.engine_pid();
        now.is_some() && now != old && !self.h.state().client.is_reattaching()
    }

    /// The app's client counts real time, and a slow machine can take it past its answer
    /// deadline while the engine is still rendering the advance: that is the machine, not a
    /// fault. The engine refuses a second advance until the first is done, so a zero advance it
    /// accepts means the first has finished. `engine` is the one that was asked.
    fn slow_advance_done(&mut self, engine: Option<u32>) {
        let mut call: Option<Call> = None;
        self.until_stepped("the slow advance finishes", |s, quiet| {
            match call.as_ref().and_then(Call::take) {
                Some(Ok(_)) => return true,
                Some(Err(_)) => call = None,
                None => {}
            }
            // Only once no message has come for a wait: asked on every frame, the refusals would
            // be messages themselves, and keep an engine busy that is slow as it is.
            if quiet && call.is_none() {
                let frames = 0;
                let client = &mut s.h.state_mut().client;
                call = Some(client.app_request(Request::Advance { frames }));
            }
            false
        });
        let now = self.engine_pid();
        assert!(
            now == engine,
            "the engine was started anew during a slow advance: process {engine:?}, now {now:?}"
        );
    }

    /// The show log's newest records, and the number of the newest.
    fn log_tail(&mut self) -> (Vec<LogEntry>, u64) {
        match self
            .request(Request::LogTail { max: Some(30) })
            .unwrap()
            .data
        {
            Some(ResultData::LogTail { entries, seq, .. }) => (entries, seq),
            other => panic!("not a log_tail answer: {other:?}"),
        }
    }

    /// The show time, in frames, of a show-log record made now, and the log's last lines. `None`
    /// when no record was made.
    pub fn device_time(&mut self) -> (Option<u64>, String) {
        let (_, before) = self.log_tail();
        let client = &mut self.h.state_mut().client;
        let mut docs = client.docs().iter();
        let own = docs.find(|d| !d.is_remote() && client.is_bound(d.key));
        if let Some(doc) = own.map(|d| d.key) {
            // Every transport action is logged, with the show time at that moment, however many
            // there are; this one names a cue no show has, so it does nothing else.
            let cue = CueId(uuid::Uuid::new_v4());
            client.transport_quiet(doc, TransportAction::TriggerReleased { cue });
        } else {
            // With no show open, a trigger; the engine logs only so many of those in ten seconds
            // of show time.
            let hotkey = openlab_core::Hotkey {
                key: "f19".into(),
                modifiers: Default::default(),
            };
            client.hotkey(&hotkey, openlab_core::protocol::HotkeyPhase::Down, None);
        }
        // The show's connection is not the app's, on which the log is asked for: the engine may
        // read that first, and the newest record would then be one from before.
        self.settle();
        let (entries, newest) = self.log_tail();
        let made = entries.last().filter(|_| newest > before);
        let time = made.and_then(|e| e.show_time);
        let lines: Vec<String> = entries
            .iter()
            .map(|e| {
                let at = e.show_time.unwrap_or(f64::NAN);
                format!("  {at:.4} s {:?} {:?}: {}", e.level, e.kind, e.message)
            })
            .collect();
        (
            time.map(|t| (t * RATE as f64).round() as u64),
            lines.join("\n"),
        )
    }

    /// The late answer to a timed-out advance is dropped by the client, so a failure of it (a
    /// stalled disk stream answered after 30 s) would go unseen. The engine logs one that gave
    /// up, with its reason, and device time must have reached every frame asked; a time that could
    /// not be read is no proof of that.
    fn assert_device_reached_asked(&mut self, engine: Option<u32>) {
        let (reached, log) = self.device_time();
        assert!(
            !log.contains(GAVE_UP) && reached.is_some_and(|r| r >= self.asked),
            "the slow advance did not finish its frames: device time reached {reached:?} of {} asked; \
             the same engine, process {engine:?}, answers; the end of its log:\n{log}",
            self.asked
        );
    }

    /// Until the engine has answered everything asked so far, and it is drawn; or until the app has
    /// ended, and its engine with it: what was still asked then is never answered.
    pub fn settle(&mut self) {
        self.frame();
        self.until("the engine's answers", |s| {
            let app = s.h.state();
            app.has_ended() || app.client.waiting() == 0
        });
    }

    pub fn window(&self) -> &Window {
        &self.h.state().windows()[0]
    }

    pub fn store(&self) -> &Store {
        let app = self.h.state();
        &app.client.doc(app.windows()[0].key).unwrap().store
    }

    /// The names of the list's rows, as drawn, in order.
    pub fn row_names(&self) -> Vec<String> {
        let store = self.store();
        let rows = self.window().rows.all().iter();
        rows.map(|r| openlab_app::cues::title(store, store.cue(r.cue).unwrap()))
            .collect()
    }

    /// The titles of the selected cues, in the list's order.
    pub fn selected(&self) -> Vec<String> {
        let store = self.store();
        let cues = self.window().selection.in_order(store).into_iter();
        cues.map(|id| openlab_app::cues::title(store, store.cue(id).unwrap()))
            .collect()
    }

    /// The title of the cue standing by.
    pub fn standby(&self) -> Option<String> {
        let store = self.store();
        let cue = store.cue(store.playhead(self.window().list)?)?;
        Some(openlab_app::cues::title(store, cue))
    }

    /// Whether something with this name is drawn.
    pub fn shows(&self, name: &str) -> bool {
        self.h.query_all_by_label_contains(name).next().is_some()
    }

    /// Where something is drawn, by its whole name.
    pub fn at(&self, name: &str) -> egui::Rect {
        if name == strings::action(Action::Go) {
            return self.go_button().rect();
        }
        self.h.get_by_label(name).rect()
    }

    /// The GO button: its name goes on with the cue it fires.
    pub fn go_button(&self) -> egui_kittest::Node<'_> {
        let go = strings::spoken::go(strings::action(Action::Go), "");
        let mut all = self.h.query_all_by_role(egui::Role::Button);
        let named = |n: &egui_kittest::Node<'_>| {
            let label = n.accesskit_node().label();
            label.is_some_and(|l| l.starts_with(&go))
        };
        all.find(named).expect("the GO button")
    }

    /// Where a cue's row or tile is drawn, if it is: its name is the title, then its state and what
    /// it is.
    pub fn row_drawn(&self, title: &str) -> Option<egui::Rect> {
        let mut rows = self.h.query_all_by_label_contains(title).filter(|n| {
            let node = n.accesskit_node();
            let label = node.label().unwrap_or_default();
            let rest = label.strip_prefix(title);
            let named = rest.is_some_and(|r| r.is_empty() || r.starts_with([',', ';']));
            named && node.role() == egui::Role::ListItem
        });
        rows.next().map(|n| n.rect())
    }

    pub fn row(&self, title: &str) -> egui::Rect {
        self.row_drawn(title)
            .unwrap_or_else(|| panic!("no row is drawn for {title}"))
    }

    /// How far the band behind `words`, the words of a table's cell, begins above them, and its
    /// colour: the last long flat box drawn before them that they stand in.
    pub fn band_behind(&self, words: &str) -> (f32, egui::Color32) {
        type Found = Result<(f32, egui::Color32), Vec<(egui::Rect, egui::Color32)>>;
        fn find(shape: &egui::Shape, words: &str, clip: egui::Rect, found: &mut Found) {
            let Err(bands) = found else { return };
            match shape {
                egui::Shape::Vec(all) => {
                    for s in all {
                        find(s, words, clip, found);
                    }
                }
                egui::Shape::Rect(r) if r.rect.height() < 40.0 && r.rect.width() > 200.0 => {
                    bands.push((r.rect, r.fill));
                }
                egui::Shape::Text(t) if t.galley.text() == words => {
                    let at = t.visual_bounding_rect();
                    let behind = bands.iter().rev().find(|(b, _)| b.contains(at.center()));
                    if let Some((band, fill)) = behind.filter(|_| clip.contains(at.center())) {
                        *found = Ok((at.top() - band.top(), *fill));
                    }
                }
                _ => {}
            }
        }
        let mut found = Err(Vec::new());
        for shape in &self.h.output().shapes {
            find(&shape.shape, words, shape.clip_rect, &mut found);
        }
        found.unwrap_or_else(|_| panic!("no band behind {words}"))
    }

    pub fn click(&mut self, name: &str) {
        let at = self.at(name).center();
        self.click_at(at, Modifiers::NONE);
    }

    pub fn click_at(&mut self, at: Pos2, modifiers: Modifiers) {
        self.h.event(Event::PointerMoved(at));
        self.frame();
        for pressed in [true, false] {
            let button = Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            };
            self.send(button, modifiers);
        }
        self.frame();
        self.frame();
    }

    /// The primary button goes down at `at`, or comes up there, and the frame is drawn.
    pub fn button(&mut self, at: Pos2, pressed: bool) {
        self.h.event(Event::PointerMoved(at));
        self.frame();
        self.h.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        self.frame();
    }

    /// The pointer moves to `at`, the buttons as they are.
    pub fn point(&mut self, at: Pos2) {
        self.h.event(Event::PointerMoved(at));
        self.frame();
    }

    /// An event with the modifiers held for it, one frame for each of the harness's steps (the
    /// modifiers going down, the event, the modifiers going up), so that what the app asks of
    /// the system in the frame of the event is taken.
    fn send(&mut self, event: Event, modifiers: Modifiers) {
        let held = modifiers != Modifiers::NONE;
        if held {
            self.h.event(Event::ModifiersChanged(modifiers));
            self.frame();
        }
        self.h.event(event);
        self.frame();
        if held {
            self.h.event(Event::ModifiersChanged(Modifiers::default()));
            self.frame();
        }
    }

    /// A press and release of the secondary button: a row's menu comes up.
    pub fn right_click_at(&mut self, at: Pos2) {
        self.h.event(Event::PointerMoved(at));
        self.frame();
        for pressed in [true, false] {
            self.h.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            self.frame();
        }
        self.frame();
    }

    /// Opens a recent workspace in the launcher, by its name: a double click. First the launcher
    /// takes in every look at its recents' files that can still answer: an answer between the
    /// two clicks can take a row away or bring one back, which moves the rows under the pointer
    /// (a thread's start and a file's look are slow on Windows). A look that has run out of time
    /// is a test's hung disk, which may never answer.
    pub fn open_recent(&mut self, name: &str) {
        let recent = Prefs::load(self.dir.path()).recent().to_vec();
        self.until("the recents' looks answer", |s| {
            let app = s.h.state();
            recent
                .iter()
                .all(|p| !app.recent_looking(p) || app.recent_reach(p) == Reach::Unreachable)
        });
        let at = self.at(name).center();
        self.double_click_at(at);
    }

    pub fn double_click_at(&mut self, at: Pos2) {
        self.click_at(at, Modifiers::NONE);
        self.click_at(at, Modifiers::NONE);
    }

    /// Picks something up, carries it and lets it go.
    pub fn drag(&mut self, from: Pos2, to: Pos2) {
        self.h.event(Event::PointerMoved(from));
        self.h.drag_at(from);
        self.frame();
        for part in [0.3, 0.6, 1.0] {
            self.h.hover_at(from + (to - from) * part);
            self.frame();
        }
        self.frame();
        self.h.drop_at(to);
        self.frame();
        self.settle();
    }

    /// The modifier keys held from now on, as the system tells it.
    pub fn hold_keys(&mut self, modifiers: Modifiers) {
        self.h.event(Event::ModifiersChanged(modifiers));
        self.frame();
    }

    /// Picks up what is at `from` and holds it over `to`, the keys held all along.
    pub fn carry(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
        self.point(from);
        self.hold_keys(modifiers);
        self.press(from, true, modifiers);
        for part in [0.3, 0.6, 1.0] {
            self.point(from + (to - from) * part);
        }
        self.frame();
    }

    /// Lets go of what is carried, and then of the keys.
    pub fn let_go(&mut self, at: Pos2, modifiers: Modifiers) {
        self.press(at, false, modifiers);
        self.hold_keys(Modifiers::NONE);
        self.settle();
    }

    fn press(&mut self, pos: Pos2, pressed: bool, modifiers: Modifiers) {
        self.h.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        });
        self.frame();
    }

    /// Presses and lets go of a key, with the text the system makes of it.
    pub fn key(&mut self, modifiers: Modifiers, key: Key) {
        self.key_down(modifiers, key, false);
        self.key_up(modifiers, key);
        self.frame();
        self.settle();
    }

    pub fn key_down(&mut self, modifiers: Modifiers, key: Key, repeat: bool) {
        let event = Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        };
        self.send(event, modifiers);
        self.frame();
    }

    /// As [`Screen::key`], without waiting for the engine to answer what the key sent.
    pub fn key_unanswered(&mut self, modifiers: Modifiers, key: Key) {
        self.key_down(modifiers, key, false);
        self.key_up(modifiers, key);
        self.frame();
    }

    pub fn key_up(&mut self, modifiers: Modifiers, key: Key) {
        let event = Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers,
        };
        self.send(event, modifiers);
    }

    /// Stops the engine's process until the guard goes, as an engine too busy to answer looks to
    /// the app: what the app sends meanwhile waits in the connection, in the order sent.
    pub fn pause_engine(&self) -> PausedEngine {
        let info =
            openlab_app::processes::read_info(&self.dir.path().join("openLab").join("engine.json"))
                .unwrap();
        assert!(hold(info.pid, true), "the engine could not be stopped");
        // It goes on for a moment, on a busy computer for longer than a request needs.
        assert!(
            (0..PAUSE_LOOKS).any(|_| at_rest(info.pid)),
            "the engine did not stop"
        );
        PausedEngine(info.pid)
    }

    /// The steady clock is `seconds` further on, for the app and for its engine.
    pub fn pass(&mut self, seconds: u64) {
        let file = ahead(self.dir.path());
        let before = std::fs::read_to_string(&file).unwrap_or_default();
        let ms = before.parse().unwrap_or(0) + seconds * 1000;
        std::fs::write(file, ms.to_string()).unwrap();
    }

    /// Types text a character at a time.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.h.event(Event::Text(c.to_string()));
        }
        self.frame();
    }

    pub fn copy(&mut self) {
        self.h.event(Event::Copy);
        self.frame();
    }

    pub fn cut(&mut self) {
        self.h.event(Event::Cut);
        self.frame();
        self.settle();
    }

    pub fn paste(&mut self) {
        let text = self.clipboard.clone();
        self.h.event(Event::Paste(text));
        self.frame();
        self.settle();
    }

    /// Drops files on the window, one by one as the system does.
    pub fn drop_files(&mut self, files: &[PathBuf]) {
        for file in files {
            let file = Arc::new(Dropped(file.clone()));
            self.h.input_mut().dropped_files.push(file);
            self.frame();
        }
        self.frame();
        self.drops_read();
    }

    /// Until what was dropped is read and its cues are made.
    pub fn drops_read(&mut self) {
        self.until("the drops are read", |s| !s.h.state().is_reading_drops());
        self.settle();
    }

    /// Drops a file or folder, and waits for nothing it leads to.
    pub fn drop_unread(&mut self, file: &Path) {
        let file = Arc::new(Dropped(file.to_owned()));
        self.h.input_mut().dropped_files.push(file);
        self.frame();
        self.frame();
        self.frame();
    }

    /// How many notices the workspace has been given.
    pub fn store_notices(&self) -> u64 {
        let key = self.window().key;
        self.h.state().client.doc(key).unwrap().notice_count
    }

    /// Drops files with the pointer at `at`, as when they are let go over that place (a cart's
    /// tile).
    pub fn drop_files_at(&mut self, at: Pos2, files: &[PathBuf]) {
        self.h.event(Event::PointerMoved(at));
        self.frame();
        self.drop_files(files);
    }

    /// An edit sent as the app sends one, and its answer drawn.
    pub fn edit(&mut self, command: Command) {
        let key = self.window().key;
        self.h.state_mut().client.edit(key, command, None);
        self.settle();
    }

    /// A port of its own the workspace listens on for OSC, by the engine's word.
    pub fn osc_port(&mut self) -> u16 {
        let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        self.osc_port_from(port)
    }

    /// [`Screen::osc_port`], `port` the first tried. A port found free can be another program's, or
    /// a test's beside this one, before the engine has it: then another is tried, well away from it,
    /// as Windows hands ports out in a row and reserves them in blocks.
    pub fn osc_port_from(&mut self, mut port: u16) -> u16 {
        let mut said = None;
        for _ in 0..50 {
            self.edit(Command::SetWorkspaceSetting {
                setting: openlab_core::WorkspaceSetting::OscPort { value: port },
            });
            let key = self.window().key;
            let call = (self.h.state_mut().client).request(key, Request::OscState);
            let mut answer = None;
            self.until("where the workspace listens", |_| {
                answer = call.take();
                answer.is_some()
            });
            match answer.unwrap().unwrap().data {
                // A change that failed keeps the port before it, open, and says why.
                Some(ResultData::Osc {
                    port: on,
                    open: true,
                    error: None,
                    ..
                }) if on == port => return port,
                other => said = other,
            }
            port = port.checked_add(101).unwrap_or(1024);
        }
        panic!("no port to listen on for OSC: {said:?}");
    }

    /// Adds Wait cues `lengths` seconds long after the list's last cue.
    pub fn add_waits(&mut self, lengths: &[f64]) {
        let key = self.window().key;
        let list = self.window().list;
        let from = self.store().workspace().cue_lists[0].cues.len();
        let commands = lengths.iter().enumerate().map(|(i, length)| {
            let kind = CueKind::Wait { duration: *length };
            Command::AddCue {
                at: Position {
                    list,
                    parent: None,
                    index: from + i,
                },
                cue: cue((from + i + 1) as u128, kind),
                auto_number: true,
            }
        });
        let commands = commands.collect();
        let client = &mut self.h.state_mut().client;
        client.edit(key, Command::Transaction { commands }, None);
        self.settle();
        // An empty list's first cue is put on standby by a message of its own, after the answer.
        if from == 0 && !lengths.is_empty() {
            self.until("the first cue on standby", |s| s.standby().is_some());
            self.settle();
        }
    }

    /// The cell of a cue's Active Cues row, across which its time runs, found by its buttons.
    pub fn scrub_cell(&self, title: &str) -> egui::Rect {
        let button = |name: &str| {
            let label = format!("{name}: {title}");
            let mut all = self.h.query_all_by_label(&label);
            all.next().map(|n| n.rect())
        };
        let left = button(strings::PAUSE)
            .or_else(|| button(strings::RESUME))
            .unwrap_or_else(|| panic!("no row of Active Cues for {title}"));
        let right = button(strings::PANIC_CUE).expect("its panic button");
        egui::Rect::from_x_y_ranges(
            (left.left() - 8.0)..=(right.right() + 8.0),
            (left.center().y - 32.0)..=(left.center().y + 32.0),
        )
    }

    /// The point `fraction` along a row's cell; past 0 and 1 is past its ends.
    pub fn along(cell: egui::Rect, fraction: f32) -> Pos2 {
        egui::pos2(cell.left() + fraction * cell.width(), cell.center().y)
    }

    /// The Active Cues lines drawn: 3 points wide and as high as a row.
    pub fn scrub_lines(&self) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Vec(all) => all.iter().for_each(|s| walk(s, out)),
                egui::Shape::Rect(r)
                    if (r.rect.width() - 3.0).abs() < 0.1
                        && (r.rect.height() - 64.0).abs() < 0.1 =>
                {
                    out.push(r.rect);
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for shape in &self.h.output().shapes {
            walk(&shape.shape, &mut out);
        }
        out
    }

    /// Where the line of `title`'s row stands, as a part of the row; none with no line.
    pub fn scrub_line(&mut self, title: &str) -> Option<f32> {
        self.frame();
        let cell = self.scrub_cell(title);
        let mut mine = self.scrub_lines().into_iter();
        let line = mine.find(|l| (l.center().y - cell.center().y).abs() < 1.0)?;
        Some((line.center().x - cell.left()) / cell.width())
    }

    /// The times `title`'s Active Cues row reads: the words under its name.
    pub fn active_words(&mut self, title: &str) -> String {
        self.frame();
        let cell = self.scrub_cell(title);
        let mut words = self.drawn_words().into_iter().filter(|(_, at, _)| {
            cell.x_range().contains(at.x) && at.y > cell.center().y && at.y < cell.bottom()
        });
        words.next().map(|w| w.0).unwrap_or_default()
    }

    /// The words drawn in the last frame, each with where it was drawn and its height.
    pub fn drawn_words(&self) -> Vec<(String, egui::Pos2, f32)> {
        let words = self
            .drawn()
            .into_iter()
            .filter(|(text, _)| !text.is_empty());
        words
            .map(|(text, rect)| (text, rect.center(), rect.height()))
            .collect()
    }

    /// Everything drawn with words (cut ones end in an ellipsis) or with a picture (no words),
    /// and where.
    pub fn drawn(&self) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Vec(all) => all.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => {
                    let cut = if t.galley.elided { "\u{2026}" } else { "" };
                    let text = format!("{}{cut}", t.galley.text());
                    out.push((text, t.visual_bounding_rect()));
                }
                egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => {
                    out.push((String::new(), m.calc_bounds()));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &self.h.output().shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    fn others_here(&self) -> bool {
        let doc = self.h.state().client.doc(self.window().key);
        doc.is_some_and(openlab_app::client::Doc::others_here)
    }

    /// The words drawn in a cell of the list.
    pub fn cell_words(&self, title: &str, column: Field) -> String {
        let cell = openlab_app::ui::cue_list::column(self.row(title), column, self.others_here());
        let words = self.drawn_words().into_iter();
        words
            .filter(|(_, at, _)| cell.contains(*at))
            .map(|(text, ..)| text)
            .collect()
    }

    /// The middle of a cell: the row of a title, under a column's heading.
    pub fn cell(&self, title: &str, column: Field) -> Pos2 {
        let row = self.row(title);
        let x = openlab_app::ui::cue_list::column(row, column, self.others_here())
            .center()
            .x;
        egui::pos2(x, row.center().y)
    }

    /// The item of the open context menu, or of its open submenu: the one of its name that is
    /// over the window.
    pub fn menu_item<'t>(&'t self, item: &'t str) -> egui_kittest::Node<'t> {
        let over = |at: Pos2| {
            let layer = self.h.ctx.layer_id_at(at);
            layer.is_some_and(|l| l.order == egui::Order::Foreground)
        };
        let mut all = self.h.query_all_by_label(item);
        let found = all.find(|n| over(n.rect().center()));
        found.unwrap_or_else(|| panic!("the menu has no {item}"))
    }

    /// How an item of the open menu is drawn: its name may be followed by its keys.
    pub fn menu_row(&self, item: &str) -> MenuRow {
        let keyed = format!("{item} ");
        let all = self.h.query_all_by_label_contains(item);
        let node = all
            .filter(|n| {
                let label = n.accesskit_node().label().unwrap_or_default();
                let layer = self.h.ctx.layer_id_at(n.rect().center());
                (label == item || label.starts_with(&keyed))
                    && layer.is_some_and(|l| l.order == egui::Order::Foreground)
            })
            .last()
            .unwrap_or_else(|| panic!("the menu has no {item}"));
        let row = node.rect();
        fn flat<'t>(shape: &'t egui::Shape, out: &mut Vec<&'t egui::Shape>) {
            match shape {
                egui::Shape::Vec(all) => all.iter().for_each(|s| flat(s, out)),
                shape => out.push(shape),
            }
        }
        let mut shapes = Vec::new();
        let drawn = &self.h.output().shapes;
        drawn.iter().for_each(|c| flat(&c.shape, &mut shapes));
        // The menu's own ground is drawn after what is under it: what follows is the menu's.
        let within = |s: &egui::Shape| row.contains(s.visual_bounding_rect().center());
        let is_name =
            |s: &egui::Shape| matches!(s, egui::Shape::Text(t) if t.galley.text() == item);
        let name = shapes.iter().rposition(|s| is_name(s) && within(s));
        let name = name.unwrap_or_else(|| panic!("{item} is not drawn"));
        let is_ground = |s: &egui::Shape| {
            matches!(s, egui::Shape::Rect(r)
                if r.rect.contains_rect(row) && r.rect.height() > row.height() + 8.0)
        };
        let ground = shapes[..name].iter().rposition(|s| is_ground(s));

        let mut out = MenuRow {
            row,
            said: node.accesskit_node().toggled(),
            fill: egui::Color32::TRANSPARENT,
            marks: Vec::new(),
            words: Vec::new(),
        };
        let own = &shapes[ground.map_or(0, |i| i + 1)..];
        for shape in own.iter().filter(|s| within(s)) {
            let at = shape.visual_bounding_rect();
            match shape {
                egui::Shape::Text(t) => {
                    let ink = t.galley.job.sections.first().map(|s| s.format.color);
                    let ink = ink.filter(|c| *c != egui::Color32::PLACEHOLDER);
                    let ink = t.override_text_color.or(ink).unwrap_or(t.fallback_color);
                    out.words.push((t.galley.text().to_owned(), at, ink));
                }
                egui::Shape::Rect(r) if r.rect.width() > row.width() * 0.9 => out.fill = r.fill,
                egui::Shape::Path(line) if !line.closed => out.marks.push((line.points.len(), at)),
                egui::Shape::LineSegment { .. } => out.marks.push((2, at)),
                _ => {}
            }
        }
        out
    }

    /// Chooses an item of the open context menu through its submenus.
    pub fn choose_in_menu(&mut self, path: &[&str]) {
        for item in path {
            let at = self.menu_item(item).rect().center();
            self.click_at(at, Modifiers::NONE);
        }
        self.settle();
    }

    /// Chooses a menu's command with the pointer.
    pub fn menu(&mut self, menu: &str, item: &str) {
        self.menu_path(&[menu, item]);
    }

    /// Chooses a command in a menu's submenus: each name is clicked in turn, the first being the
    /// menu itself.
    pub fn menu_path(&mut self, path: &[&str]) {
        let (menu, items) = path.split_first().expect("a menu");
        self.click(menu);
        for item in items {
            let at = {
                let mut found = self.h.query_all_by_label_contains(item);
                let node = found.next();
                node.unwrap_or_else(|| panic!("{menu} has no {item}"))
                    .rect()
            };
            self.click_at(at.center(), Modifiers::NONE);
        }
        self.settle();
    }

    /// The app goes away with no goodbye, as when it is killed. The engine's folder is left.
    pub fn killed(mut self) -> tempfile::TempDir {
        self.abandoned = true;
        // Its engine plays on, in the folder handed back: the next app on it waits for that one.
        let empty = tempfile::tempdir().unwrap();
        // The paths alone: replacing the guards would drop them, and wait for that engine.
        empty.path().clone_into(&mut self.ended.0);
        empty.path().clone_into(&mut self.removed.0);
        std::mem::replace(&mut self.dir, empty)
    }

    /// Another instance of the app was started with these files.
    pub fn hand_over(&mut self, files: Vec<PathBuf>) {
        self.handed.send(files).unwrap();
        self.frame();
    }
}

/// An engine stopped by [`Screen::pause_engine`]: it goes on when this goes, a failed test
/// included, so no stopped engine is left behind.
#[must_use]
pub struct PausedEngine(u32);

impl Drop for PausedEngine {
    fn drop(&mut self) {
        // Not checked: a panic here, while a failed test unwinds, would abort the run.
        let _ = hold(self.0, false);
    }
}

/// How often a pause looks whether the engine has stopped.
const PAUSE_LOOKS: usize = 100_000;

/// Whether every thread of the stopped process `pid` is at rest: `kill` does not wait for that, and
/// each thread stops only as it gets the processor next.
#[cfg(target_os = "linux")]
fn at_rest(pid: u32) -> bool {
    std::thread::yield_now();
    let threads = std::fs::read_dir(format!("/proc/{pid}/task")).unwrap();
    let stopped = |stat: String| (stat.rsplit_once(") ")).is_some_and(|(_, s)| s.starts_with('T'));
    // A thread that ended meanwhile has no file any more.
    let mut stats =
        threads.filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("stat")).ok());
    stats.all(stopped)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn at_rest(pid: u32) -> bool {
    let ps = std::process::Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .output();
    ps.is_ok_and(|out| out.stdout.trim_ascii_start().starts_with(b"T"))
}

/// Suspending a thread only asks for it, too. Reading its registers waits until it has left the
/// program for the system, which holds it there: the documented way to know that it is suspended.
#[cfg(windows)]
fn at_rest(pid: u32) -> bool {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    /// `THREADENTRY32`.
    #[repr(C)]
    #[derive(Default)]
    struct Entry {
        size: u32,
        usage: u32,
        thread: u32,
        owner: u32,
        priorities: [i32; 2],
        flags: u32,
    }
    /// `CONTEXT`, with room to spare; what is wanted of it is set at a place of each processor's.
    #[repr(C, align(16))]
    struct Registers([u32; 1024]);
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn Thread32Next(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn OpenThread(access: u32, inherit: i32, thread: u32) -> *mut c_void;
        fn GetThreadContext(thread: *mut c_void, registers: *mut Registers) -> i32;
    }
    const SNAP_THREADS: u32 = 4;
    const THREAD_GET_CONTEXT: u32 = 8;
    /// `ContextFlags`' place in units of 4 bytes, and `CONTEXT_CONTROL`.
    const WANTED: (usize, u32) = if cfg!(target_arch = "aarch64") {
        (0, 0x0040_0001)
    } else {
        (12, 0x0010_0001)
    };

    let mut entry = Entry {
        size: size_of::<Entry>() as u32,
        ..Entry::default()
    };
    // SAFETY: takes plain numbers, and gives a new handle or -1.
    let threads = unsafe { CreateToolhelp32Snapshot(SNAP_THREADS, 0) };
    if threads.is_null() || threads as isize == -1 {
        return false;
    }
    // SAFETY: the handle was opened just now and is owned by nothing else.
    let threads = unsafe { OwnedHandle::from_raw_handle(threads) };
    let mut seen = false;
    // SAFETY: the handle is open until the end of this function, and the entry says its size.
    let mut more = unsafe { Thread32First(threads.as_raw_handle(), &mut entry) } != 0;
    while more {
        if entry.owner == pid {
            // SAFETY: takes plain numbers, and gives a new handle or null.
            let thread = unsafe { OpenThread(THREAD_GET_CONTEXT, 0, entry.thread) };
            if thread.is_null() {
                return false;
            }
            // SAFETY: as above.
            let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            let mut registers = Registers([0; 1024]);
            registers.0[WANTED.0] = WANTED.1;
            // SAFETY: the handle is open with the right this needs, and the registers are larger
            // and at least as aligned as any processor's.
            if unsafe { GetThreadContext(thread.as_raw_handle(), &mut registers) } == 0 {
                return false;
            }
            seen = true;
        }
        // SAFETY: as for the first.
        more = unsafe { Thread32Next(threads.as_raw_handle(), &mut entry) } != 0;
    }
    seen
}

/// Stops every thread of process `pid`, or lets them go on. Whether it could.
#[cfg(not(windows))]
fn hold(pid: u32, stop: bool) -> bool {
    let pid = pid.to_string();
    let signal = if stop { "-STOP" } else { "-CONT" };
    std::process::Command::new("kill")
        .args([signal, &pid])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(windows)]
fn hold(pid: u32, stop: bool) -> bool {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    }
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtSuspendProcess(process: *mut c_void) -> i32;
        fn NtResumeProcess(process: *mut c_void) -> i32;
    }
    const PROCESS_SUSPEND_RESUME: u32 = 0x0800;

    // SAFETY: takes plain numbers, and gives a new handle or null.
    let process = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
    if process.is_null() {
        return false;
    }
    // SAFETY: the handle was opened just now and is owned by nothing else.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let raw = process.as_raw_handle();
    // SAFETY: the handle is open until the end of this function, with the right both calls need.
    let status = unsafe {
        if stop {
            NtSuspendProcess(raw)
        } else {
            NtResumeProcess(raw)
        }
    };
    status >= 0
}

impl std::ops::Drop for Screen {
    fn drop(&mut self) {
        if !self.abandoned {
            self.h.state_mut().client.end(true);
        }
    }
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("not read".to_owned())
    }
}

/// Answers each dialog with the next of `picks`; an empty path leaves that dialog up, as one the
/// operator has not answered yet.
fn picker(picks: Rc<RefCell<VecDeque<PathBuf>>>) -> Picker {
    let open = RefCell::new(Vec::new());
    Box::new(move |_: Wanted, wake: Waker| {
        let (send, receive) = mpsc::channel();
        match picks.borrow_mut().pop_front() {
            Some(pick) if pick.as_os_str().is_empty() => open.borrow_mut().push(send),
            pick => {
                send.send(pick).unwrap();
                wake();
            }
        }
        receive
    })
}

/// Every place a name is drawn, top to bottom, the rows of a cue at rest among them: after a semicolon
/// a row says what the cue is.
pub fn all_at(s: &Screen, name: &str) -> Vec<egui::Rect> {
    let at_rest = format!("{name};");
    let rows = s.h.query_all_by_label_contains(&at_rest).filter(|n| {
        let label = n.accesskit_node().label();
        label.is_some_and(|l| l.starts_with(&at_rest))
    });
    let named = s.h.query_all_by_label(name);
    let mut found: Vec<_> = named.chain(rows).map(|n| n.rect()).collect();
    found.sort_by(|a, b| a.top().total_cmp(&b.top()));
    found
}

pub fn cue_id(n: u128) -> CueId {
    CueId(uuid::Uuid::from_u128(n))
}

pub fn cue(n: u128, kind: CueKind) -> Cue {
    Cue {
        id: cue_id(n),
        number: None,
        name: format!("cue {n}"),
        notes: String::new(),
        notes_runs: Vec::new(),
        color: CueColor::None,
        second_color: CueColor::None,
        flagged: false,
        armed: true,
        auto_load: false,
        skip_if_disarmed: false,
        pre_wait: 0.0,
        post_wait: 0.0,
        continue_mode: ContinueMode::DoNotContinue,
        triggers: Triggers {
            hotkey: None,
            hotkey_enabled: true,
            wall_clock: Default::default(),
            midi: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: FadeAndStopOthers::default(),
        duck_others: DuckOthers::default(),
        cart_position: None,
        kind,
    }
}

/// A 48 kHz stereo WAV file of a quiet steady level (the self-check's own).
pub fn wav(path: &Path, seconds: f64) {
    openlab_app::ui::self_check::wav(path, seconds).unwrap();
}

/// The desktops of a computer in a test, never this one's: Windows keeps each display's picture while the pictures
/// are off, so all that changes is the switch, the colour and whether a picture's file is there.
#[derive(Default)]
pub struct Desktops {
    pub state: std::sync::Mutex<openlab_adapters::desktop::State>,
    /// What the system refuses: the colour, the switch.
    pub refuses: std::sync::Mutex<(bool, bool)>,
    /// The app's note as it was when the first thing was changed.
    pub noted: std::sync::Mutex<Option<String>>,
    pub file: PathBuf,
    /// Held: the system does not answer.
    pub hung: std::sync::Mutex<()>,
}

pub const TEAL: u32 = 0x0080_8000;

impl Desktops {
    /// Two displays with pictures on a teal ground, and `app` set on them, its note in the test's folder.
    pub fn stand_in(s: &mut Screen) -> Arc<Self> {
        let display = |id: &str| openlab_adapters::desktop::Display {
            id: id.into(),
            lost: false,
        };
        let all = Arc::new(Self {
            state: std::sync::Mutex::new(openlab_adapters::desktop::State {
                displays: vec![display("V1"), display("V2")],
                pictures: true,
                colour: TEAL,
            }),
            file: s.dir.path().join("openLab/desktop-before-black.json"),
            ..Self::default()
        });
        all.start(s);
        all
    }

    /// The app started on them.
    pub fn start(self: &Arc<Self>, s: &mut Screen) {
        let folder = self.file.parent().unwrap().to_owned();
        s.h.state_mut().desktop =
            openlab_app::ui::desktop::Blackout::new(Some(self.clone()), &folder);
    }

    pub fn shown(&self) -> (bool, u32) {
        let state = self.state.lock().unwrap();
        (state.pictures, state.colour)
    }

    fn note_it(&self) {
        let mut noted = self.noted.lock().unwrap();
        if noted.is_none() {
            *noted = std::fs::read_to_string(&self.file).ok();
        }
    }
}

impl openlab_adapters::desktop::Desktop for Desktops {
    fn state(&self) -> std::io::Result<openlab_adapters::desktop::State> {
        drop(self.hung.lock());
        Ok(self.state.lock().unwrap().clone())
    }

    fn set_colour(&self, colour: u32) -> std::io::Result<()> {
        if self.refuses.lock().unwrap().0 {
            return Err(std::io::Error::other("refused"));
        }
        self.note_it();
        self.state.lock().unwrap().colour = colour;
        Ok(())
    }

    fn show_pictures(&self, on: bool) -> std::io::Result<()> {
        if self.refuses.lock().unwrap().1 {
            return Err(std::io::Error::other("refused"));
        }
        self.note_it();
        self.state.lock().unwrap().pictures = on;
        Ok(())
    }
}

/// How a menu's item is drawn.
#[derive(Debug)]
pub struct MenuRow {
    pub row: egui::Rect,
    /// Whether it is checked, as a screen reader is told; none of an item that never is.
    pub said: Option<egui::accesskit::Toggled>,
    /// What is under it, clear while nothing is.
    pub fill: egui::Color32,
    /// The lines in it, each with how many points it has: a tick has three, a dash two.
    pub marks: Vec<(usize, egui::Rect)>,
    /// Its name, then its keys, each in its colour.
    pub words: Vec<(String, egui::Rect, egui::Color32)>,
}

impl MenuRow {
    /// Where its name starts.
    pub fn name(&self) -> f32 {
        self.words[0].1.left()
    }

    /// The points of the mark drawn in the column left of its name; none: 0.
    pub fn mark(&self) -> usize {
        let before = |(_, at): &&(usize, egui::Rect)| at.right() < self.name();
        self.marks.iter().find(before).map_or(0, |m| m.0)
    }
}

/// The stage host built beside the test engine, when it is: only the video job builds it.
pub fn stage_host() -> Option<PathBuf> {
    let host =
        engine_program().with_file_name(format!("openlab-stage{}", std::env::consts::EXE_SUFFIX));
    host.is_file().then_some(host)
}

/// The file a test run's skips are recorded in, set by `scripts/rust-checks.sh`, which prints
/// them after the run.
const SKIPS_ENV: &str = "OPENLAB_TEST_SKIPS";
/// Set where a missing stage host or movie must fail the test and not skip it (the video job).
const REQUIRE_ENV: &str = "OPENLAB_REQUIRE_STAGE";

/// Whether the run requires the stage host's tests to run, never skip.
pub fn stage_required() -> bool {
    std::env::var_os(REQUIRE_ENV).is_some()
}

/// Ends a test that cannot run here: recorded as a skip where the run reports skips, and a
/// failure where the stage host is required or skips are not reported.
pub fn skip(why: &str) {
    use std::io::Write;
    let name = std::thread::current().name().unwrap_or("a test").to_owned();
    let file = std::env::var_os(SKIPS_ENV);
    assert!(
        std::env::var_os(REQUIRE_ENV).is_none() && file.is_some(),
        "{why} (set {SKIPS_ENV} to record this as a skip)"
    );
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file.unwrap())
        .unwrap();
    out.write_all(format!("skip {name}: {why}\n").as_bytes())
        .unwrap();
}

/// A movie of `frames` frames at `fps` made at `path` by the stage host (`--make-test-media`;
/// `kind` is `h264`, the system's encoder, with its sound tracks after it), or why this machine
/// cannot make it. A hung tool is killed.
pub fn make_movie(
    host: &Path,
    path: &Path,
    kind: &str,
    frames: u16,
    fps: u16,
) -> Result<(), String> {
    let mut tool = std::process::Command::new(host);
    tool.arg("--make-test-media")
        .arg(kind)
        .arg(path)
        .arg(frames.to_string())
        .arg(fps.to_string());
    let out = run_tool(tool)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// A PNG still made at `path` by the stage host, or why this machine cannot make it.
pub fn make_still(host: &Path, path: &Path) -> Result<(), String> {
    let mut tool = std::process::Command::new(host);
    tool.arg("--make-test-media").arg("png").arg(path);
    let out = run_tool(tool)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Whether `movie` is decoded reliably here, so a test may count on its frames being drawn:
/// by a software decoder (as the stage host's `--test-decoder` finds the system picks for
/// it), or by the video hardware of a machine that is not virtual. A Mac's paravirtual
/// video decoder under a hypervisor has failed and stalled good movies on CI. Windows has
/// no such virtual decoder.
pub fn decodes_reliably(host: &Path, movie: &Path) -> Result<bool, String> {
    let mut tool = std::process::Command::new(host);
    tool.arg("--test-decoder").arg(movie);
    let out = run_tool(tool)?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || (said != "software" && said != "hardware") {
        return Err(format!(
            "{said} {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(said == "software" || !virtual_machine())
}

/// Whether this is a Mac running under a hypervisor.
fn virtual_machine() -> bool {
    if cfg!(windows) {
        return false;
    }
    std::process::Command::new("sysctl")
        .args(["-n", "kern.hv_vmm_present"])
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "1")
}

/// Runs a media tool with its output taken; a hung one is killed after 180 s.
fn run_tool(mut tool: std::process::Command) -> Result<std::process::Output, String> {
    let child = tool
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let id = child.id();
    let (done, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(child.wait_with_output());
    });
    match answer.recv_timeout(Duration::from_secs(180)) {
        Ok(out) => out.map_err(|e| e.to_string()),
        Err(_) => {
            // The tool hung: the thread above ends with it.
            #[cfg(windows)]
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/PID", &id.to_string()])
                .output();
            #[cfg(not(windows))]
            let _ = std::process::Command::new("kill")
                .args(["-9", &id.to_string()])
                .output();
            Err("the media tool hung".into())
        }
    }
}

/// How many columns of a waveform are drawn inside `wave`: upright lines of any height.
pub fn wave_columns(s: &Screen, wave: egui::Rect) -> usize {
    fn walk(shape: &egui::Shape, wave: egui::Rect) -> usize {
        match shape {
            egui::Shape::Vec(all) => all.iter().map(|s| walk(s, wave)).sum(),
            egui::Shape::LineSegment { points: [a, b], .. } => {
                let inside = wave.shrink(8.0).contains(*a) && wave.shrink(8.0).contains(*b);
                usize::from(a.x == b.x && inside)
            }
            _ => 0,
        }
    }
    let shapes = &s.h.output().shapes;
    shapes.iter().map(|c| walk(&c.shape, wave)).sum()
}
