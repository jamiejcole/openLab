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

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use openlab_app::client::{Answer, Call, Client, ClientEvent, DocKey};
use openlab_app::processes::EngineLaunch;
use openlab_app::session::Session;
use openlab_app::store::Store;
use openlab_core::protocol::{Request, ResultData};
use openlab_core::{
    ContinueMode, Cue, CueColor, CueId, CueKind, CueListId, DuckOthers, FadeAndStopOthers,
    SecondTrigger, Triggers,
};

pub const RATE: u64 = 48_000;

/// The test-support engine beside the test's own build.
pub fn engine_program() -> PathBuf {
    let engine = Path::new(env!("CARGO_BIN_EXE_openlab-app"))
        .with_file_name(format!("openlab-engine{}", std::env::consts::EXE_SUFFIX));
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
        arguments: vec!["--virtual-device".into(), "stepped".into()],
        ends_with_app: true,
    }
}

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub client: Client,
    pub events: Vec<ClientEvent>,
    woken: mpsc::Receiver<()>,
    origin: Instant,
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
        let (wake, woken) = mpsc::channel();
        let session = Session::start(
            launch,
            std::sync::Arc::new(move || {
                let _ = wake.send(());
            }),
        )
        .unwrap();
        Self {
            dir,
            client: Client::new(session),
            events: Vec::new(),
            woken,
            origin: Instant::now(),
        }
    }

    pub fn pump(&mut self) {
        self.client.pump(self.origin.elapsed().as_secs_f64());
        self.events.extend(self.client.take_events());
    }

    /// Takes in messages until `done`.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "never came: {what}"
            );
            let _ = self.woken.recv_timeout(Duration::from_millis(20));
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

    /// Waits for a request that the engine's document worker answers: on a stepped engine that is
    /// taken in only as time is asked to move.
    pub fn worked(&mut self, call: &Call) -> Answer {
        for _ in 0..50 {
            self.pump();
            if let Some(answer) = call.take() {
                return answer;
            }
            self.advance(0.0);
        }
        panic!("no answer from the document worker");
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
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: FadeAndStopOthers::default(),
        duck_others: DuckOthers::default(),
        kind,
    }
}

/// A 48 kHz stereo WAV file of a quiet steady level.
pub fn wav(path: &Path, seconds: f64) {
    let frames = (seconds * RATE as f64) as u32;
    let bytes = frames * 4;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend((RATE as u32).to_le_bytes());
    out.extend((RATE as u32 * 4).to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(bytes.to_le_bytes());
    for i in 0..frames {
        let v: i16 = if i % 96 < 48 { 8000 } else { -8000 };
        out.extend(v.to_le_bytes());
        out.extend(v.to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}
