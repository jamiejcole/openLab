// SPDX-License-Identifier: GPL-3.0-or-later

//! The installed app checking itself (`openLab.exe --self-check <folder>`), so a packaging run
//! can prove the program it ships starts and plays, with what a release build has: it makes a
//! workspace, adds a sound it writes, GOes, waits for the cue's time to move, takes a picture of
//! its own window, stops, saves and quits as the operator would. When the engine's output device
//! is gone GO is refused, as it is for an operator then; that is said, not failed.
//!
//! Everything it leaves is in the folder: the sound, the workspace, `window.png` and
//! `self-check.txt`, which ends with `PASS` or `FAIL` and why. A question or the alarm is a
//! failure: nothing in this run asks the operator anything.
//!
//! It acts only on the workspace its own New made. An engine that already has a workspace open
//! when it connects (one still playing a show after its app went) is not its to use: it fails at
//! once and leaves that engine running, its shows untouched.

use std::io::{self, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, ColorImage, Context};
use openlab_core::CueId;
use openlab_core::protocol::{DeviceState, DocId, ResultData};

use super::actions::Action;
use super::files::{Picker, Wanted};
use super::window::Do;
use super::{App, transport};
use crate::client::{Call, DocKey};
use crate::store::{self, Store};

/// The argument that starts it, followed by the folder.
pub const ARGUMENT: &str = "--self-check";
/// The whole run takes at most this long, however it goes ([`watch`]).
pub const LIMIT: Duration = Duration::from_secs(180);
/// What it writes in its folder.
pub const SOUND: &str = "self-check.wav";
pub const WORKSPACE: &str = "self-check.openlab";
pub const PICTURE: &str = "window.png";
pub const REPORT: &str = "self-check.txt";
/// Written by whoever pictures the whole screen meanwhile; the window waits for it, up to
/// [`HOLD`], so the picture shows the cue playing.
pub const SCREEN: &str = "screen.png";

/// The sound's length: longer than the run, so it still plays when the screen is pictured.
const SOUND_SECONDS: f64 = 30.0;
/// The time the cue must show before it counts as playing.
const PLAYED: f64 = 0.25;
/// How long a GO may wait to be seen.
const GO_WAIT: f64 = 20.0;
/// How long a refused GO is watched before it counts as refused.
const REFUSED_WAIT: f64 = 2.0;
/// How long the window waits for the screen's picture.
const HOLD: f64 = 15.0;

/// How the run ended: what was seen, or why it failed. Shared with the thread that holds the
/// time limit and with `main`, which turns it into the exit status.
pub type Outcome = Arc<Mutex<Option<Result<String, String>>>>;

/// What is wrong with the system's own windows, looked at while the cue plays: the program looks at
/// their icon; a test draws without the system, so it has no window to look at.
pub type Look = fn() -> Option<String>;

/// The step the run is at, with what it knows.
#[derive(Debug)]
enum Step {
    Connecting,
    Opening {
        call: Call,
    },
    /// The engine made the workspace; its window is on its way.
    Binding {
        doc: DocId,
    },
    Adding {
        key: DocKey,
    },
    Going {
        key: DocKey,
        cue: CueId,
        since: f64,
    },
    Picturing {
        key: DocKey,
        seen: String,
    },
    Holding {
        key: DocKey,
        seen: String,
        until: f64,
    },
    Stopping {
        key: DocKey,
        seen: String,
    },
    Saving {
        key: DocKey,
        seen: String,
    },
    Over,
}

pub struct SelfCheck {
    folder: PathBuf,
    step: Step,
    /// The workspace its own New made, once the engine has said which.
    own: Option<DocId>,
    outcome: Outcome,
    /// The window's picture, once the system has read it back.
    picture: Arc<Mutex<Option<Arc<ColorImage>>>>,
    look: Look,
}

impl SelfCheck {
    pub fn new(folder: PathBuf, outcome: Outcome, look: Look) -> Self {
        Self {
            folder,
            look,
            step: Step::Connecting,
            own: None,
            outcome,
            picture: Arc::default(),
        }
    }

    /// Whether it has ended, and how.
    pub fn outcome(&self) -> Option<Result<String, String>> {
        self.outcome.lock().ok().and_then(|o| o.clone())
    }

    /// One step, after the app has taken in what came this frame.
    pub fn step(&mut self, app: &mut App, ctx: &Context) {
        if matches!(self.step, Step::Over) {
            return;
        }
        // Wakes the app to look again: it otherwise sleeps until something comes.
        ctx.request_repaint_after(Duration::from_millis(50));
        if let Some(question) = app.question() {
            let why = format!("a question was asked: {:?}", question.kind);
            return self.fail(app, why);
        }
        if let Some(alarm) = &app.alarm {
            let why = format!("the alarm is up: {} {}", alarm.headline, alarm.text);
            return self.fail(app, why);
        }
        let now = app.now();
        match std::mem::replace(&mut self.step, Step::Over) {
            Step::Connecting => {
                if !app.client.is_connected() || app.client.is_reattaching() {
                    self.step = Step::Connecting;
                } else if app.client.listed() > 0 || !app.client.docs().is_empty() {
                    let why = format!(
                        "the engine already has a workspace open ({}): a show may be running \
                         on it, so it is left alone; quit openLab and end its engine first",
                        app.client.listed().max(app.client.docs().len())
                    );
                    self.fail(app, why);
                } else {
                    let call = app.client.new_workspace();
                    self.step = Step::Opening { call };
                }
            }
            Step::Opening { call } => match call.take() {
                None => self.step = Step::Opening { call },
                Some(Ok(body)) => match body.data {
                    Some(ResultData::Opened { doc }) => {
                        self.own = Some(doc);
                        self.step = Step::Binding { doc };
                    }
                    other => self.fail(app, format!("New answered {other:?}")),
                },
                Some(Err(failure)) => self.fail(app, format!("New failed: {failure:?}")),
            },
            Step::Binding { doc } => {
                let key = app
                    .client
                    .docs()
                    .iter()
                    .find(|d| d.id == doc && !d.detached)
                    .map(|d| d.key)
                    .filter(|key| app.windows.iter().any(|w| w.key == *key));
                match key {
                    Some(key) => {
                        let sound = self.folder.join(SOUND);
                        if let Err(e) = wav(&sound, SOUND_SECONDS) {
                            let why = format!("could not write {}: {e}", sound.display());
                            return self.fail(app, why);
                        }
                        app.carry_out(ctx, key, vec![Do::Files(vec![sound])]);
                        self.step = Step::Adding { key };
                    }
                    None => self.step = Step::Binding { doc },
                }
            }
            Step::Adding { key } => {
                let ready = app.windows.iter().find(|w| w.key == key).and_then(|w| {
                    let store = &app.client.doc(key)?.store;
                    let cue = store.playhead(w.list)?;
                    store.durations.contains_key(&cue).then_some(cue)
                });
                match ready {
                    Some(cue) => {
                        app.act(ctx, Some(key), Action::Go);
                        self.step = Step::Going {
                            key,
                            cue,
                            since: now,
                        };
                    }
                    None => self.step = Step::Adding { key },
                }
            }
            Step::Going { key, cue, since } => {
                let Some(store) = app.client.doc(key).map(|d| &d.store) else {
                    return self.fail(app, "the workspace closed".into());
                };
                match went(store, cue, now - since) {
                    Went::Waiting => self.step = Step::Going { key, cue, since },
                    Went::Failed(why) => self.fail(app, why),
                    Went::Seen(seen) => {
                        let (slot, wake) = (self.picture.clone(), ctx.clone());
                        ctx.request_screenshot(move |image| {
                            if let Ok(mut slot) = slot.lock() {
                                *slot = Some(image);
                            }
                            wake.request_repaint();
                        });
                        self.step = Step::Picturing { key, seen };
                    }
                }
            }
            Step::Picturing { key, seen } => match self.picture.lock().ok().and_then(|p| p.clone())
            {
                Some(image) => {
                    if let Some(why) = (self.look)() {
                        return self.fail(app, why);
                    }
                    let path = self.folder.join(PICTURE);
                    if let Err(e) = png(&path, &image) {
                        return self.fail(app, format!("could not write {}: {e}", path.display()));
                    }
                    self.step = Step::Holding {
                        key,
                        seen,
                        until: now + HOLD,
                    };
                }
                None => self.step = Step::Picturing { key, seen },
            },
            Step::Holding { key, seen, until } => {
                if self.folder.join(SCREEN).is_file() || now >= until {
                    app.act(ctx, Some(key), Action::StopAll);
                    self.step = Step::Stopping { key, seen };
                } else {
                    self.step = Step::Holding { key, seen, until };
                }
            }
            Step::Stopping { key, seen } => {
                match app.client.doc(key).map(|d| transport::is_playing(&d.store)) {
                    Some(false) => {
                        app.act(ctx, Some(key), Action::Save);
                        self.step = Step::Saving { key, seen };
                    }
                    Some(true) => self.step = Step::Stopping { key, seen },
                    None => self.fail(app, "the workspace closed".into()),
                }
            }
            Step::Saving { key, seen } => {
                let Some(document) = app.client.doc(key).map(|d| &d.store.document) else {
                    return self.fail(app, "the workspace closed".into());
                };
                if document.path.is_some() && !document.dirty {
                    self.end(Ok(seen));
                    app.act(ctx, None, Action::Quit);
                } else {
                    self.step = Step::Saving { key, seen };
                }
            }
            Step::Over => {}
        }
    }

    /// Ends the run with `why`, and the app with it. The engine is told to quit too only when
    /// every workspace it has open is the one this run made: a show of anyone else's plays on.
    fn fail(&mut self, app: &mut App, why: String) {
        self.end(Err(why));
        let shutdown = only_own(&app.client, self.own_key(app), self.own);
        app.client.end(shutdown);
        app.ended = true;
    }

    /// The key of the workspace this run made, once it has a window.
    fn own_key(&self, app: &App) -> Option<DocKey> {
        let own = self.own?;
        app.client
            .docs()
            .iter()
            .find(|d| d.id == own)
            .map(|d| d.key)
    }

    fn end(&mut self, outcome: Result<String, String>) {
        self.step = Step::Over;
        report(&self.folder, &outcome);
        if let Ok(mut slot) = self.outcome.lock() {
            slot.get_or_insert(outcome);
        }
    }
}

/// Whether the engine has no workspace open but the run's own (`key` once bound, `doc` as the
/// engine named it), so ending the engine with the app ends nothing else.
fn only_own(client: &crate::client::Client, key: Option<DocKey>, doc: Option<DocId>) -> bool {
    let own_now = key.and_then(|k| client.doc(k)).map(|d| d.id).or(doc);
    client.docs().iter().all(|d| key == Some(d.key))
        && client.workspaces.iter().all(|w| own_now == Some(w.doc))
}

enum Went {
    Waiting,
    Seen(String),
    Failed(String),
}

/// What became of the GO `after` seconds on.
fn went(store: &Store, cue: CueId, after: f64) -> Went {
    if let Some(p) = store.progress.get(&cue)
        && p.elapsed >= PLAYED
        && store::is_running(store.state(cue).state)
    {
        return Went::Seen(format!(
            "played: the cue's time moved to {:.2} s",
            p.elapsed
        ));
    }
    let state = store.state(cue);
    if !no_device(store) {
        return if after > GO_WAIT {
            Went::Failed(format!("GO did not play the cue: it is {:?}", state.state))
        } else {
            Went::Waiting
        };
    }
    if after < REFUSED_WAIT {
        return Went::Waiting;
    }
    match state.state {
        other if store::is_running(other) && after <= GO_WAIT => Went::Waiting,
        other if store::is_running(other) => Went::Failed(format!(
            "no output device, and the cue is {other:?} with no time after GO"
        )),
        other => Went::Seen(format!(
            "no output device: GO did not play, the cue is {other:?} ({:?})",
            state.reason
        )),
    }
}

/// The engine has no output device playing, as its status says.
fn no_device(store: &Store) -> bool {
    store
        .status
        .as_ref()
        .is_some_and(|s| s.device.name.is_none() || s.device.state != DeviceState::Ok)
}

/// The files dialogs answer in a self-check: Save As gives the folder's workspace; anything
/// else is cancelled.
pub fn picker(folder: PathBuf) -> Picker {
    Box::new(move |wanted, wake| {
        let (send, receive) = std::sync::mpsc::channel();
        let chosen = matches!(wanted, Wanted::SaveAs { .. }).then(|| folder.join(WORKSPACE));
        let _ = send.send(chosen);
        wake();
        receive
    })
}

/// Ends the process with a failure if it still runs after [`LIMIT`]: a hung window, or one
/// that passed but does not quit, cannot hold a packaging run.
pub fn watch(folder: PathBuf, outcome: Outcome) {
    let _ = std::thread::Builder::new()
        .name("self-check limit".into())
        .spawn(move || {
            std::thread::sleep(LIMIT);
            let passed = outcome.lock().is_ok_and(|o| matches!(*o, Some(Ok(_))));
            let why = if passed {
                format!("it passed but had not quit after {} s", LIMIT.as_secs())
            } else {
                format!("not over after {} s", LIMIT.as_secs())
            };
            report(&folder, &Err(why));
            std::process::exit(EXIT_LATE);
        });
}

/// The exit status of a run that went past its limit.
pub const EXIT_LATE: i32 = 3;

/// Writes the report: one line, `PASS` or `FAIL` and what was seen or why.
pub fn report(folder: &Path, outcome: &Result<String, String>) {
    let line = match outcome {
        Ok(seen) => format!("PASS {seen}\n"),
        Err(why) => format!("FAIL {why}\n"),
    };
    crate::applog::log(&format!("self-check: {}", line.trim_end()));
    let _ = std::fs::write(folder.join(REPORT), line);
}

/// A 48 kHz stereo 16-bit WAV file of a quiet square wave.
pub fn wav(path: &Path, seconds: f64) -> io::Result<()> {
    const RATE: u32 = 48_000;
    let frames = (seconds.clamp(0.0, 600.0) * f64::from(RATE)) as u32;
    let bytes = frames * 4;
    let mut out = BufWriter::new(std::fs::File::create(path)?);
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + bytes).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?;
    out.write_all(&RATE.to_le_bytes())?;
    out.write_all(&(RATE * 4).to_le_bytes())?;
    out.write_all(&4u16.to_le_bytes())?;
    out.write_all(&16u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&bytes.to_le_bytes())?;
    for i in 0..frames {
        let v: i16 = if i % 96 < 48 { 8000 } else { -8000 };
        out.write_all(&v.to_le_bytes())?;
        out.write_all(&v.to_le_bytes())?;
    }
    out.flush()
}

/// Writes `image` as an RGBA PNG file.
pub fn png(path: &Path, image: &ColorImage) -> io::Result<()> {
    let [w, h] = image.resolution();
    let (Ok(width), Ok(height)) = (u32::try_from(w), u32::try_from(h)) else {
        return Err(io::Error::other("the picture is too large"));
    };
    let pixels: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|c| c.to_srgba_unmultiplied())
        .collect();
    let out = BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = ::png::Encoder::new(out, width, height);
    encoder.set_color(::png::ColorType::Rgba);
    encoder.set_depth(::png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(&pixels).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)
}

/// The app with a self-check running beside it.
pub struct Checked {
    pub app: App,
    pub check: SelfCheck,
}

impl eframe::App for Checked {
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        eframe::App::logic(&mut self.app, ctx, frame);
        self.check.step(&mut self.app, ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        eframe::App::ui(&mut self.app, ui, frame);
    }

    fn on_exit(&mut self) {
        eframe::App::on_exit(&mut self.app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    /// Save As is answered with the folder's workspace; every other dialog is cancelled.
    #[test]
    fn the_check_saves_in_its_folder_and_chooses_nothing_else() {
        let folder = PathBuf::from("check");
        let pick = picker(folder.clone());
        let wake: crate::session::Waker = Arc::new(|| {});
        let save = Wanted::SaveAs {
            name: "x".into(),
            folder: None,
        };
        assert_eq!(
            pick(save, wake.clone()).recv().unwrap(),
            Some(folder.join(WORKSPACE))
        );
        for other in [
            Wanted::Workspace,
            Wanted::Media { video: false },
            Wanted::Folder,
        ] {
            assert_eq!(pick(other, wake.clone()).recv().unwrap(), None);
        }
    }

    fn store_with(status: Option<&str>) -> Store {
        use openlab_core::protocol::{DocumentState, ServerMessage, Snapshot};
        use openlab_core::{CueListId, NetworkPatchId, PatchId, Workspace, WorkspaceId};
        let id = uuid::Uuid::from_u128;
        let workspace = Workspace::new_empty(
            WorkspaceId(id(1)),
            CueListId(id(2)),
            PatchId(id(3)),
            NetworkPatchId(id(4)),
        );
        let mut store = Store::new(Snapshot {
            revision: 1,
            runtime_seq: 0,
            document: DocumentState::default(),
            workspace,
            cue_states: Vec::new(),
            problems: Vec::new(),
            group_warnings: Vec::new(),
            playheads: Vec::new(),
            active_list: None,
            previewing: Vec::new(),
            previews_fading: Vec::new(),
            played: Vec::new(),
            playlist_next: Vec::new(),
            warnings: Vec::new(),
            media_durations: Vec::new(),
            shown_times: Vec::new(),
            auditioning: Vec::new(),
        });
        if let Some(json) = status {
            let message: ServerMessage = serde_json::from_str(json).unwrap();
            store.apply(message);
        }
        store
    }

    /// A GO that plays nothing is a failure where a device plays, and what any operator meets
    /// where none does: said, after a moment, not failed.
    #[test]
    fn a_go_with_no_device_is_seen_refused_and_one_with_a_device_must_play() {
        let cue = CueId(uuid::Uuid::from_u128(9));
        let lost = include_str!("../../../../fixtures/protocol/server/status_device_lost.json");
        let ok = include_str!("../../../../fixtures/protocol/server/status.json");

        let none = store_with(Some(lost));
        assert!(matches!(went(&none, cue, 0.5), Went::Waiting));
        let Went::Seen(seen) = went(&none, cue, REFUSED_WAIT + 0.1) else {
            panic!("not seen")
        };
        assert!(seen.starts_with("no output device"), "{seen}");

        for store in [store_with(Some(ok)), store_with(None)] {
            assert!(matches!(
                went(&store, cue, REFUSED_WAIT + 0.1),
                Went::Waiting
            ));
            assert!(matches!(went(&store, cue, GO_WAIT + 0.1), Went::Failed(_)));
        }
    }

    /// The picture is written as the window looked: its size and its colours, unpremultiplied.
    #[test]
    fn the_picture_is_a_png_of_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.png");
        let mut pixels = vec![Color32::from_rgb(10, 20, 30); 6];
        pixels[5] = Color32::from_rgba_unmultiplied(200, 100, 50, 128);
        png(&path, &ColorImage::new([3, 2], pixels)).unwrap();
        let decoder = ::png::Decoder::new(io::BufReader::new(std::fs::File::open(&path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut data = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut data).unwrap();
        assert_eq!((reader.info().width, reader.info().height), (3, 2));
        assert_eq!(&data[..4], &[10, 20, 30, 255]);
        let last = &data[20..24];
        assert!(last[3] == 128 && last[0].abs_diff(200) <= 2, "{last:?}");
        // A folder where the file should be is an error, not a panic.
        assert!(png(dir.path(), &ColorImage::new([1, 1], vec![Color32::RED])).is_err());
    }
}
