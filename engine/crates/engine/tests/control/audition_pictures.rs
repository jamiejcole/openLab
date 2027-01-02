// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Pictures of auditions (PB-09): Video and Text cues tried in a window, on a stage of the show or
//! nowhere while the show's pictures play on. Two stage hosts, the show's and the auditions', are
//! shell stand-ins that open every picture at once; what each was sent says what it would draw.

use std::path::Path;
use std::time::Duration;

use crate::devices::patch_b;
use crate::show::process::{alive, shell};
use crate::show::*;
use crate::video_effects::{HOST, line, movie, next_words, probe, stage_id, text_cue, video_cue};
use openlab_core::protocol::{
    ClientMessage, ErrorCode, Outcome, Request, ServerMessage, StageEntry, TransportAction,
    WireWarning,
};
use openlab_core::stage_link::{
    Crowd, EffectsState, FileId, FromStage, LINK_VERSION, LinkLevel, ToStage, decode_to_stage,
    encode,
};
use openlab_core::{
    AuditionOutput, AuditionOutputs, AuditionRow, AuditionVideo, Command, ContinueMode, Cue,
    CueKind, CueProperty, CueState, DeviceInfo, PatchMapping, PictureLook, PlayCount, ScrubOf,
    Stage, StageId, Workspace, WorkspaceSetting,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{Control, ControlConfig, DocSource, Inbox, reply_channel};
use openlab_engine::stage::{StageHostConfig, WriterGate};
use serde_json::json;
use uuid::Uuid;

const HOUSE: usize = 0;
const PHONES: usize = 2;

/// One stand-in stage host: what it was sent, its supervisor's clock and the pids it had.
struct Host {
    gate: WriterGate,
    clock: HandClock,
    dir: tempfile::TempDir,
    /// How long it may take to answer a ping (its supervisor's).
    answers: Duration,
}

impl Host {
    fn new() -> Self {
        Self::with_memory(Some(8 << 30))
    }

    /// One that may use so much graphics memory.
    fn with_memory(memory: Option<u64>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let hello = line(&FromStage::Hello {
            version: LINK_VERSION,
            pid: 7,
            video: true,
            effects: true,
            memory,
        });
        // It has built what draws effects.
        let built = line(&FromStage::EffectsStatus {
            picture: None,
            state: EffectsState::Drawn,
            reason: None,
        });
        std::fs::write(dir.path().join("hello"), hello + &built).unwrap();
        next_words(dir.path(), "");
        Self {
            gate: WriterGate::default(),
            clock: HandClock::new(),
            dir,
            answers: Duration::from_secs(5),
        }
    }

    fn config(&self) -> StageHostConfig {
        // While `holds` is there, it says of no picture that it is open.
        let host = HOST.replacen("printf", "[ -e \"$1/holds\" ] || printf", 1);
        let script = host.replacen("while", "echo \"$me\" >> \"$1/pids\"\nwhile", 1);
        let mut host = StageHostConfig::new(shell());
        host.args = ["-c", &script, "sh", self.dir.path().to_str().unwrap()]
            .map(str::to_owned)
            .to_vec();
        host.writer_gate = Some(self.gate.clone());
        host.answer_within = self.answers;
        self.clock.drive(&mut host);
        host
    }

    /// The processes started so far, oldest first.
    fn pids(&self) -> Vec<u32> {
        let text = std::fs::read_to_string(self.dir.path().join("pids")).unwrap_or_default();
        text.lines().map(|l| l.trim().parse().unwrap()).collect()
    }

    /// Every message it was sent of stages and pictures, over all its processes.
    fn sent(&self) -> Vec<ToStage> {
        (self.gate.written().iter())
            .map(|l| decode_to_stage(l.as_bytes()).unwrap())
            .filter(|m| {
                !matches!(
                    m,
                    ToStage::Hello { .. }
                        | ToStage::Ping { .. }
                        | ToStage::Clock { .. }
                        | ToStage::App { .. }
                        | ToStage::ShowOn { .. }
                        | ToStage::Auditions { .. }
                        | ToStage::TestCard { .. }
                ) && !matches!(m, ToStage::Unload { picture } if *picture >= MARKER)
            })
            .collect()
    }

    /// Whether a show runs, each time it was told.
    fn told_show_on(&self) -> Vec<bool> {
        (self.gate.written().iter())
            .filter_map(|l| match decode_to_stage(l.as_bytes()).unwrap() {
                ToStage::ShowOn { on } => Some(on),
                _ => None,
            })
            .collect()
    }

    fn loads(&self) -> Vec<(u64, StageId)> {
        (self.sent().iter())
            .filter_map(|m| match m {
                ToStage::Load { picture, stage, .. } => Some((*picture, *stage)),
                _ => None,
            })
            .collect()
    }

    fn plays(&self) -> Vec<(u64, u64)> {
        (self.sent().iter())
            .filter_map(|m| match m {
                ToStage::Play { picture, at, .. } => Some((*picture, *at)),
                _ => None,
            })
            .collect()
    }

    /// What it was sent from its first play on, each picture by the file it shows (which of those
    /// opened ahead has which number is the probes' speed).
    fn since_play(&self) -> Vec<String> {
        let sent = self.sent();
        let mut files = Vec::new();
        for m in &sent {
            if let ToStage::Load { picture, file, .. } = m {
                files.push((format!("picture: {picture},"), format!("picture: {file},")));
            }
        }
        let play = |m: &ToStage| matches!(m, ToStage::Play { .. });
        let from = sent.iter().position(play).expect("a play");
        (sent[from..].iter())
            .map(|m| {
                (files.iter()).fold(format!("{m:?}"), |text, (id, file)| text.replace(id, file))
            })
            .collect()
    }

    /// The titles of the windows of the last stage set.
    fn windows(&self) -> Vec<String> {
        (self.sent().iter().rev())
            .find_map(|m| match m {
                ToStage::Stages { stages, .. } => {
                    Some(stages.iter().filter_map(|s| s.monitor.clone()).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    }
}

/// Unloads of pictures from here on are a test's, to know what was written before them.
const MARKER: u64 = 1 << 60;

struct Rig {
    s: OfflineShow,
    show: Host,
    trial: Host,
    markers: u64,
}

fn stage_b() -> StageId {
    StageId(Uuid::from_u128(0x5_0002))
}

fn text(n: u128) -> Cue {
    text_cue(n, PictureLook::default())
}

fn film(n: u128) -> Cue {
    video_cue(n, &movie(), json!([]))
}

/// Auditions' pictures on `video`, their sound on the headphones.
fn outputs(video: AuditionVideo) -> AuditionOutputs {
    AuditionOutputs {
        audio: AuditionOutput::Patch(patch_b()),
        video,
        ..AuditionOutputs::default()
    }
}

/// `cues` with two stages, the house on patch A and the headphones on patch B.
fn show_of(cues: Vec<Cue>, video: AuditionVideo) -> (Workspace, ControlConfig) {
    let mut ws = workspace(cues);
    ws.stages = vec![
        Stage::new(stage_id(), "Front", 640, 360),
        Stage::new(stage_b(), "Back", 640, 360),
    ];
    let mut patch = ws.patches[0].clone();
    (patch.id, patch.name) = (patch_b(), "Phones".into());
    ws.patches.push(patch);
    ws.settings.audition = outputs(video);
    let mut c = config(&ws);
    c.devices = vec![DeviceInfo {
        name: "Offline".into(),
        output_channels: 4,
    }];
    map(&mut c, &ws);
    c.mixer_patches = 4;
    c.picture_probe = Some(probe);
    (ws, c)
}

fn map(c: &mut ControlConfig, ws: &Workspace) {
    for (patch, channels) in [(patch_id(), vec![0, 1]), (patch_b(), vec![2, 3])] {
        let mapping = PatchMapping {
            device: "Offline".into(),
            channels,
            system: false,
        };
        c.machine.set_patch_mapping(ws.id, patch, mapping).unwrap();
    }
}

fn open((ws, c): (Workspace, ControlConfig)) -> OfflineShow {
    let mut m = mixer_config();
    (m.output_channels, m.patches) = (4, 4);
    let mut s = OfflineShow::new(ws, m, c).unwrap();
    s.settle_media();
    s
}

impl Rig {
    fn new(cues: Vec<Cue>, video: AuditionVideo) -> Self {
        Self::beside(cues, video, Host::new())
    }

    /// With `trial` for the auditions.
    fn beside(cues: Vec<Cue>, video: AuditionVideo, trial: Host) -> Self {
        Self::on(cues, video, Host::new(), trial)
    }

    fn on(cues: Vec<Cue>, video: AuditionVideo, show: Host, trial: Host) -> Self {
        let shown = |c: &&Cue| match &c.kind {
            CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => stage.is_some(),
            _ => false,
        };
        let children = cues.iter().flat_map(|c| match &c.kind {
            CueKind::Group { children, .. } => children.as_slice(),
            _ => &[],
        });
        let ahead = cues.iter().chain(children).filter(shown).count().min(4);
        let (ws, mut c) = show_of(cues, video);
        c.clock = HandClock::epoch(&[&show.clock, &trial.clock]);
        c.stage_host = Some(show.config());
        c.audition_host = Some(trial.config());
        let mut s = open((ws, c));
        // Opened ahead too, so what the show's is sent next is of what the test does.
        let primed = |c: &Control| match c.pictures_primed() {
            (0, _) => c.picture_opens_ahead() == 0,
            (asked, open) => asked == open && asked == ahead,
        };
        assert!(s.wait_for(|c| c.stage_host_pid().is_some() && primed(c)));
        Self {
            s,
            show,
            trial,
            markers: 0,
        }
    }

    fn window(cues: Vec<Cue>) -> Self {
        Self::new(cues, AuditionVideo::Window)
    }

    /// Waits until each stage host that is up was written all it was sent.
    fn written(&mut self) {
        self.markers += 1;
        let picture = MARKER + self.markers;
        let unload = ToStage::Unload { picture };
        self.s.control().send_stage_picture(unload.clone());
        let marker = encode(&unload).unwrap().trim_end().to_owned();
        let mut gates = vec![self.show.gate.clone()];
        if self.s.control().audition_host_pid().is_some() {
            self.s.control().send_audition_picture(unload);
            gates.push(self.trial.gate.clone());
        }
        let done = |g: &WriterGate| g.written().contains(&marker);
        assert!(self.s.wait_for(|_| gates.iter().all(done)));
    }

    fn act(&mut self, action: TransportAction) {
        let done = result(&self.s.transport(action));
        assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
    }

    fn audition(&mut self, n: u128) {
        let (cue, audition) = (id(n), true);
        self.act(TransportAction::Start { cue, audition });
    }

    /// Auditions cue `n` and runs until its picture is on the stage host of the auditions.
    fn audition_in_window(&mut self, n: u128) {
        self.audition(n);
        self.s.run(2 * BLOCK);
        assert!(self.auditioning(n));
        assert!(self.s.control().audition_host_pid().is_some());
        self.written();
    }

    fn auditioning(&self, n: u128) -> bool {
        self.s.control().engine().is_auditioning(id(n))
    }

    fn state(&self, n: u128) -> CueState {
        self.s.control().engine().state(id(n))
    }

    fn command(&mut self, command: Command) {
        let id = self.s.request_id();
        let done = result(&self.s.send(ClientMessage::Command {
            id,
            command: Box::new(command),
            coalesce: None,
        }));
        assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
    }

    fn set_video(&mut self, value: AuditionVideo) {
        let value = AuditionRow::Video { value };
        let setting = WorkspaceSetting::Audition { row: value };
        self.command(Command::SetWorkspaceSetting { setting });
    }

    fn windows(&mut self, open: bool) -> Outcome {
        self.windows_of(open, false)
    }

    fn windows_of(&mut self, open: bool, every: bool) -> Outcome {
        let id = self.s.request_id();
        let request = Request::SetAuditionWindows { open, every };
        result(&self.s.send(ClientMessage::Request { id, request }))
    }

    fn always(&mut self, on: bool) {
        let id = self.s.request_id();
        let request = Request::SetAlwaysAudition { on };
        let done = result(&self.s.send(ClientMessage::Request { id, request }));
        assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
    }

    fn audition_go(&mut self) {
        let (list, audition) = (list_id(), true);
        self.act(TransportAction::Go { list, audition });
    }

    /// Waits until the picture of one cue stands by for an audition, and says which file it is.
    fn standing_by(&mut self) -> String {
        assert!(self.s.wait_for(|c| c.audition_pictures_primed() == (1, 1)));
        self.written();
        let sent = self.trial.sent();
        let is_up = |id: &u64| {
            !(sent.iter()).any(|m| matches!(m, ToStage::Unload { picture } if picture == id))
        };
        (sent.iter().rev())
            .find_map(|m| match m {
                ToStage::Load { picture, file, .. } if is_up(picture) => Some(file.clone()),
                _ => None,
            })
            .unwrap()
    }

    /// Some wakes later still no picture stands by for an audition.
    fn none_stands_by(&mut self) {
        self.s.run(8 * BLOCK);
        assert_eq!(self.s.control().audition_pictures_primed(), (0, 0));
    }

    /// The stage host of the auditions says `text`.
    fn trial_says(&mut self, text: String) {
        next_words(self.trial.dir.path(), text);
        let (stage, frame) = (stage_id(), 1);
        let say = ToStage::TestCard { stage, frame };
        self.s.control().send_audition_picture(say);
    }

    /// The operator closes the window of `stage`.
    fn close_window(&mut self, stage: StageId) {
        self.trial_says(line(&FromStage::MonitorClosed { stage }));
        assert!(self.s.wait_for(|c| !c.audition_window_open(stage)));
    }

    /// The stage host of the auditions crashes, or hangs until it is killed.
    fn lose_trial(&mut self, hangs: bool) {
        let marker = self.trial.dir.path().join("hangs");
        if hangs {
            std::fs::write(&marker, "").unwrap();
        } else {
            let _ = std::fs::remove_file(&marker);
        }
        let was = self.s.control().audition_host_pid();
        assert!(was.is_some());
        self.s.control().hang_audition_host();
        let (s, trial) = (&mut self.s, &self.trial);
        assert!(s.wait_for(|c| {
            // The first second sends the ping it does not answer; the rest is its answer time.
            if hangs && c.audition_host_pid() == was {
                trial.clock.nudge_auditions(c);
            }
            c.audition_host_pid().is_some_and(|pid| Some(pid) != was)
        }));
    }

    /// The show's stage host crashes, and the next is up.
    fn lose_show(&mut self) {
        let was = self.s.control().stage_host_pid();
        assert!(was.is_some());
        self.s.control_mut().hang_stage_host();
        let next = |c: &Control| c.stage_host_pid().is_some_and(|pid| Some(pid) != was);
        assert!(self.s.wait_for(next));
    }

    /// The show's stage host answers again (the next one: what `holds` kept back is not said).
    fn lose_show_quietly(&mut self, holds: &Path) {
        std::fs::remove_file(holds).unwrap();
        self.lose_show();
        self.quiet();
    }

    /// Runs until nothing is opening ahead for the show, or left to.
    fn quiet(&mut self) {
        loop {
            assert!(self.s.wait_for(|c| {
                let (asked, open) = c.pictures_primed();
                c.stage_host_pid().is_some() && asked == open
            }));
            let before = self.s.control().picture_opens_ahead();
            self.s.run(2 * BLOCK);
            let (asked, open) = self.s.control().pictures_primed();
            if asked == open && self.s.control().picture_opens_ahead() == before {
                return;
            }
        }
    }

    /// Whether the show's stage host that is up was asked to draw effects.
    fn effects_on(&mut self) -> bool {
        self.written();
        let all = self.show.gate.written();
        let hello = all.iter().rfind(|l| l.contains("\"hello\"")).unwrap();
        matches!(
            decode_to_stage(hello.as_bytes()).unwrap(),
            ToStage::Hello { effects: true, .. }
        )
    }

    /// The show's stage host hangs until it is killed, and the next is up.
    fn hang_show(&mut self) {
        std::fs::write(self.show.dir.path().join("hangs"), "").unwrap();
        self.show.clock.hang_until_killed(&mut self.s, 5);
        assert!(self.s.wait_for(|c| c.stage_host_pid().is_some()));
        std::fs::remove_file(self.show.dir.path().join("hangs")).unwrap();
    }

    /// The show's stage host crashes twice as cue `tried` is auditioned beside cue 1.
    fn crash_twice_beside(&mut self, tried: u128) {
        for _ in 0..2 {
            self.quiet();
            self.audition(tried);
            self.s.run(2 * BLOCK);
            assert!(self.auditioning(tried));
            assert_eq!(self.state(1), CueState::Running);
            self.lose_show();
            self.s.run(2 * BLOCK);
        }
        self.quiet();
        self.audition(tried);
        self.s.run(2 * BLOCK);
        assert!(!self.auditioning(tried), "auditioned a third time");
    }

    fn notices(&mut self) -> Vec<String> {
        notices(&self.s.take_outbound())
    }

    fn heard(&self, channel: usize) -> bool {
        first_nonzero(&self.s.channel(channel)).is_some()
    }
}

fn result(replies: &[ServerMessage]) -> Outcome {
    (replies.iter())
        .find_map(|m| match m {
            ServerMessage::Result { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .expect("no result")
}

fn notices(msgs: &[ServerMessage]) -> Vec<String> {
    (warnings(msgs).into_iter())
        .filter_map(|w| match w {
            WireWarning::Notice { code, .. } => Some(code),
            _ => None,
        })
        .collect()
}

/// #692 flow 13: a movie plays in the show; a Video and a Text cue auditioned in windows are drawn
/// on a stage host of their own, on copies of the stages with no output, in a window named for the
/// stage, the movie's sound on the headphones in step with its picture. What the show's stage host
/// is sent and what the house hears are to the message and the sample what they are without.
#[test]
fn an_audition_in_a_window_leaves_the_shows_pictures_and_sound_as_they_are() {
    let cues = vec![film(1), film(2), text(3)];
    let run = |auditions: bool| {
        let mut rig = Rig::window(cues.clone());
        start(&mut rig.s, 1);
        rig.s.run(1000);
        if auditions {
            rig.audition_in_window(2);
            rig.audition_in_window(3);
        } else {
            rig.s.run(4 * BLOCK);
        }
        rig.s.run_until(6000);
        rig.written();
        rig
    };
    let (tried, plain) = (run(true), run(false));
    assert_eq!(tried.show.since_play(), plain.show.since_play());
    assert_eq!(tried.s.channel(HOUSE), plain.s.channel(HOUSE));
    assert!(plain.trial.pids().is_empty(), "started without need");
    assert_eq!(tried.trial.pids().len(), 1);

    assert_eq!(tried.trial.windows(), ["Front"]);
    for m in tried.trial.sent() {
        if let ToStage::Stages { stages, routes } = m {
            assert!(routes.is_empty());
            assert!(stages.iter().all(|s| s.regions.is_empty() && !s.keep_black));
        }
    }
    let on: Vec<StageId> = tried.trial.loads().iter().map(|(_, s)| *s).collect();
    assert_eq!(on, [stage_id(), stage_id()]);
    let (_, at) = tried.trial.plays()[0];
    let phones = first_nonzero(&tried.s.channel(PHONES)).unwrap() as u64;
    let house = first_nonzero(&plain.s.channel(HOUSE)).unwrap() as u64;
    let (_, shown) = plain.show.plays()[0];
    assert_eq!(phones - at, house - shown, "its sound is not in step");
}

/// #692 flow 14: the stage host of the auditions crashes, or hangs: its auditions end with a
/// notice each and are not sent to the next one, where the next audition plays; the show's stage
/// host gets no message more, and nothing is held against it.
#[test]
fn a_lost_audition_host_ends_its_auditions_and_nothing_of_the_show() {
    for hangs in [false, true] {
        let mut rig = Rig::window(vec![film(1), text(2), film(3), text(4)]);
        start(&mut rig.s, 1);
        for n in [2, 3] {
            rig.audition_in_window(n);
        }
        rig.notices();
        let (before, loads) = (rig.show.sent(), rig.trial.loads().len());
        rig.lose_trial(hangs);
        rig.s.run(2 * BLOCK);
        let from = rig.s.channel(PHONES).len();
        rig.s.run(2 * BLOCK);
        assert!(rig.s.channel(PHONES)[from..].iter().all(|x| *x == 0.0));
        assert!(!rig.auditioning(2) && !rig.auditioning(3), "{hangs}");
        assert_eq!(rig.notices(), ["audition_failed", "audition_failed"]);
        rig.written();
        assert_eq!(rig.trial.loads().len(), loads, "sent again");
        // The next one may have been sent a picture before the engine knew the last was gone.
        let dropped = |m: &&ToStage| matches!(m, ToStage::Unload { .. });
        assert_eq!(rig.trial.sent().iter().filter(dropped).count(), 2);
        assert_eq!(rig.show.sent(), before);
        assert_eq!(rig.show.pids().len(), 1);
        assert_eq!(rig.state(1), CueState::Running);
        assert_eq!(rig.s.control().picture_trials(), 0);
        assert!(rig.s.control().engine().broken_cues().is_empty());
        rig.audition_in_window(4);
        assert_eq!(rig.trial.loads().len(), loads + 1);
    }
}

/// A stage host of the auditions that crashes over and over is given a pause: an audition then says
/// so and is skipped. The show's is started at once after a crash of its own, its picture back.
#[test]
fn the_crashes_of_one_stage_host_do_not_count_against_the_other() {
    let mut rig = Rig::window(vec![text(1), text(2)]);
    start(&mut rig.s, 1);
    rig.audition_in_window(2);
    for _ in 0..4 {
        rig.lose_trial(false);
    }
    rig.s.control().hang_audition_host();
    let paused = |c: &Control| c.audition_host_paused();
    assert!(rig.s.wait_for(paused));
    rig.s.run(BLOCK);
    rig.notices();
    rig.audition(2);
    rig.s.run(BLOCK);
    assert!(!rig.auditioning(2));
    assert_eq!(rig.notices(), ["audition_failed"]);
    assert_eq!(rig.show.pids().len(), 1);

    let played = rig.show.plays()[0];
    rig.lose_show();
    rig.s.run(BLOCK);
    rig.written();
    assert_eq!(rig.show.plays(), [played, played], "not sent back");
    assert_eq!(rig.state(1), CueState::Running);
}

fn entry(rig: &mut Rig, stage: StageId) -> StageEntry {
    let id = rig.s.request_id();
    let request = Request::ListRouteDisplays;
    match result(&rig.s.send(ClientMessage::Request { id, request })) {
        Outcome::Ok(body) => match body.data {
            Some(openlab_core::protocol::ResultData::RouteDisplays { stages, .. }) => {
                stages.into_iter().find(|s| s.stage == stage).unwrap()
            }
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// #692 flow 13: the operator closes the window mid-cue: the cue runs on, its picture kept; the next
/// audition on that stage opens it again. `set_audition_windows` shows the windows of the
/// stages auditioned, or of every stage before the first audition, and hides those open; clients
/// are told which are open.
#[test]
fn a_closed_window_stops_nothing_and_opens_again() {
    let mut rig = Rig::window(vec![text(1), text(2)]);
    assert!(matches!(rig.windows(false), Outcome::Ok(_)));
    assert!(rig.trial.pids().is_empty(), "none is open");
    assert!(matches!(rig.windows(true), Outcome::Ok(_)));
    assert!(rig.s.wait_for(|c| c.audition_host_pid().is_some()));
    assert!(entry(&mut rig, stage_id()).audition_window);
    assert!(entry(&mut rig, stage_b()).audition_window);
    assert!(matches!(rig.windows(false), Outcome::Ok(_)));
    assert!(!entry(&mut rig, stage_b()).audition_window);
    rig.audition_in_window(1);
    assert!(entry(&mut rig, stage_id()).audition_window);
    assert!(!entry(&mut rig, stage_b()).audition_window);
    rig.close_window(stage_id());
    rig.s.run(4 * BLOCK);
    rig.written();
    assert!(rig.auditioning(1));
    assert_eq!(rig.s.control().audition_pictures(), 1);
    assert!(rig.trial.windows().is_empty());
    assert!(!entry(&mut rig, stage_id()).audition_window);
    rig.audition_in_window(2);
    assert_eq!(rig.trial.windows(), ["Front"]);
    for (open, titles) in [
        (false, vec![]),
        (true, vec!["Front"]),
        (true, vec!["Front"]),
    ] {
        assert!(matches!(rig.windows(open), Outcome::Ok(_)));
        rig.written();
        assert_eq!(rig.trial.windows(), titles);
        assert!(rig.auditioning(1) && rig.auditioning(2));
    }
    let raised = |m: &ToStage| matches!(m, ToStage::RaiseMonitor { .. });
    assert!(
        rig.trial.sent().iter().any(raised),
        "one open comes forward"
    );
    // As OSC asks for them: those of every stage, though one alone was auditioned on.
    assert!(matches!(rig.windows_of(true, true), Outcome::Ok(_)));
    rig.written();
    assert_eq!(rig.trial.windows(), ["Front", "Back"]);
    let gone = |m: &ToStage| matches!(m, ToStage::Unload { .. } | ToStage::Stop { .. });
    assert!(!rig.trial.sent().iter().any(gone));
}

/// Every choice of the picture row: the show's own stage, another stage of the show, nowhere, a
/// window. The cue runs to its end on time with each, its sound where the sound row says.
#[test]
fn each_choice_sends_the_picture_where_it_says() {
    let choices = [
        (AuditionVideo::Unchanged, Some(stage_id())),
        (AuditionVideo::Stage(stage_b()), Some(stage_b())),
        (AuditionVideo::None, None),
        (AuditionVideo::Window, None),
    ];
    for (choice, on_show) in choices {
        for own_stage in [true, false] {
            // Only a cue shown elsewhere can do without a stage of its own.
            let redirected = matches!(choice, AuditionVideo::Stage(_) | AuditionVideo::None);
            if !own_stage && !redirected {
                continue;
            }
            let mut cue = film(1);
            if let (CueKind::Video { stage, .. }, false) = (&mut cue.kind, own_stage) {
                *stage = None;
            }
            let mut rig = Rig::new(vec![cue], choice);
            let at = rig.s.now();
            rig.audition(1);
            rig.s.run(2 * BLOCK);
            assert!(rig.auditioning(1), "{choice:?} {own_stage}");
            rig.written();
            let shown: Vec<_> = rig.show.plays().iter().map(|(p, _)| *p).collect();
            let on: Vec<_> = (rig.show.loads().iter())
                .filter(|(p, _)| shown.contains(p))
                .map(|(_, stage)| *stage)
                .collect();
            assert_eq!(on, Vec::from_iter(on_show), "{choice:?}");
            let windowed = usize::from(choice == AuditionVideo::Window);
            assert_eq!(rig.trial.plays().len(), windowed, "{choice:?}");
            assert_eq!(rig.trial.pids().len(), windowed, "{choice:?}");
            // The movie lasts a second from when its picture was ready.
            rig.s.run_until(at + 7000);
            assert!(rig.auditioning(1), "{choice:?}");
            rig.s.run_until(at + 9500);
            assert!(!rig.auditioning(1), "{choice:?}");
            assert!(rig.heard(PHONES) && !rig.heard(HOUSE), "{choice:?}");
            assert_eq!(rig.notices(), Vec::<String>::new(), "{choice:?}");
            assert_eq!(rig.s.control().audition_pictures(), 0);
        }
    }
}

/// In a new show a Video cue tried while another plays there never reaches the show's stage: its
/// picture is in a window, though nobody chose one.
#[test]
fn an_audition_with_nothing_set_never_reaches_the_shows_stage() {
    let mut rig = Rig::new(vec![text(1), film(2)], AuditionOutputs::default().video);
    start(&mut rig.s, 1);
    rig.s.run(2 * BLOCK);
    rig.written();
    let (loads, plays) = (rig.show.loads(), rig.show.plays());
    rig.audition_in_window(2);
    assert_eq!((rig.show.loads(), rig.show.plays()), (loads, plays.clone()));
    assert_eq!(rig.trial.plays().len(), 1);
    assert_eq!(rig.trial.windows(), ["Front"]);
    // Started in the show it does come on the stage.
    start(&mut rig.s, 2);
    rig.s.run(2 * BLOCK);
    rig.written();
    assert_eq!(rig.show.plays().len(), plays.len() + 1);
}

/// A cue whose stage is gone is skipped with a notice, shown nowhere, and the next cue of its
/// sequence starts on time.
#[test]
fn an_audition_with_no_stage_is_skipped_and_its_sequence_keeps_time() {
    for choice in [AuditionVideo::Window, AuditionVideo::Unchanged] {
        let mut first = text(1);
        if let CueKind::Text { stage, .. } = &mut first.kind {
            *stage = None;
        }
        first.continue_mode = ContinueMode::AutoContinue;
        first.post_wait = secs(1000);
        let tone = wav(&[0.5; 4000]);
        let mut rig = Rig::new(vec![first, audio(2, &tone, 0)], choice);
        rig.written();
        let ahead = rig.show.sent();
        let at = rig.s.now();
        rig.audition(1);
        rig.s.run(3000);
        rig.written();
        assert_eq!(rig.notices(), ["audition_output_unusable"]);
        assert_eq!(
            first_nonzero(&rig.s.channel(PHONES)),
            Some(at as usize + 1000)
        );
        assert_eq!(rig.show.sent(), ahead);
        assert!(rig.trial.loads().is_empty());
        assert!(!rig.heard(HOUSE));
    }
}

/// An auditioning cue started in the show leaves its window and starts afresh on its stage; an
/// audition of a cue playing there starts nothing; an auditioned Fade or Stop aimed at one leaves
/// its picture alone.
#[test]
fn an_audition_and_a_run_of_the_show_leave_each_other_alone() {
    let fade = |n, target| {
        let mut c = crate::live_levels::master_fade(n, target, 800, 0.0);
        if let CueKind::Fade { geometry, .. } = &mut c.kind {
            *geometry =
                serde_json::from_value(json!({ "fade_opacity": true, "opacity": 0.0 })).unwrap();
        }
        c
    };
    let stop = cue(
        4,
        CueKind::Stop {
            target: Some(id(1)),
        },
    );
    let mut rig = Rig::window(vec![text(1), text(2), fade(3, 1), stop, fade(5, 2)]);
    start(&mut rig.s, 1);
    rig.audition_in_window(2);
    let shown = rig.show.plays().len();
    for n in [3, 4, 1] {
        rig.audition(n);
        rig.s.run(1000);
    }
    rig.written();
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.show.plays().len(), shown);
    let moved = |m: &&ToStage| matches!(m, ToStage::Ramp { .. } | ToStage::Stop { .. });
    assert_eq!(rig.show.sent().iter().filter(moved).count(), 0);
    // The Fade of the one auditioning moves it, in its window.
    rig.audition(5);
    rig.s.run(1000);
    rig.written();
    assert_eq!(rig.trial.sent().iter().filter(moved).count(), 1);
    assert_eq!(rig.show.sent().iter().filter(moved).count(), 0);

    start(&mut rig.s, 2);
    rig.s.run(1000);
    rig.written();
    assert!(!rig.auditioning(2));
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(rig.show.plays().len(), shown + 1);
    assert_eq!(rig.s.control().audition_pictures(), 0);
    assert_eq!(rig.show.sent().iter().filter(moved).count(), 0);
}

/// Edits of an auditioning cue's look are seen in its window; put on another stage or patch, it
/// stays where it is, and the next audition goes where the cue is now. Its stage deleted, it ends.
#[test]
fn an_auditioning_picture_stays_where_it_is() {
    let mut rig = Rig::window(vec![film(1), text(2)]);
    let on = |stage| CueProperty::Stage { value: Some(stage) };
    let set = |rig: &mut Rig, n: u128, property| {
        let id = id(n);
        rig.command(Command::SetCueProperty { id, property });
        rig.s.run(2 * BLOCK);
        rig.written();
    };
    for n in [1, 2] {
        rig.audition_in_window(n);
        set(&mut rig, n, on(stage_b()));
    }
    let value = openlab_core::BlendMode::Add;
    set(&mut rig, 2, CueProperty::BlendMode { value });
    rig.set_video(AuditionVideo::Stage(stage_id()));
    rig.s.run(2 * BLOCK);
    assert!(rig.auditioning(1) && rig.auditioning(2));
    assert_eq!(rig.trial.plays().len(), 2);
    let edits = |m: &&ToStage| matches!(m, ToStage::Geometry { .. });
    assert_eq!(rig.trial.sent().iter().filter(edits).count(), 1);
    assert!(rig.heard(PHONES) && !rig.heard(HOUSE));
    rig.set_video(AuditionVideo::Window);
    rig.command(Command::RemoveStage { id: stage_id() });
    rig.s.run(2 * BLOCK);
    assert!(!rig.auditioning(2), "shown on a stage that is gone");
    assert_eq!(rig.s.control().audition_pictures(), 0);
    rig.audition_in_window(2);
    assert_eq!(rig.trial.loads().last().unwrap().1, stage_b());
    assert_eq!(rig.trial.windows(), ["Back"]);
}

/// The line of a movie's or a still's row let go at another time: the picture goes on there with its
/// sound, a paused one shows that frame, a loop stays in its pass, and it ends when the rest is over.
#[test]
fn a_dragged_picture_goes_on_from_the_point_in_the_show_and_auditioning() {
    for audition in [false, true] {
        let still = video_cue(2, &file("png", b"still"), json!([]));
        let mut cues = vec![film(1), still, film(3)];
        for c in &mut cues {
            c.continue_mode = ContinueMode::AutoFollow;
            let CueKind::Video {
                duration, timing, ..
            } = &mut c.kind
            else {
                panic!("another kind")
            };
            match c.id {
                one if one == id(2) => *duration = Some(1.0),
                one if one == id(3) => timing.last_slice_play_count = PlayCount::Endless,
                _ => {}
            }
        }
        cues.insert(2, cue(9, CueKind::Memo));
        cues.insert(1, cue(8, CueKind::Memo));
        let mut rig = Rig::window(cues);
        let on = |rig: &mut Rig, n| {
            let cue = id(n);
            rig.act(TransportAction::Start { cue, audition });
            rig.s.run(1600);
            rig.written();
        };
        let drag = |rig: &mut Rig, n, to, of| {
            let at = rig.s.now();
            rig.act(TransportAction::Scrub { cue: id(n), to, of });
            rig.s.run(400);
            rig.written();
            at
        };
        // Where the picture last played from, and the sample it did so on.
        let plays = |rig: &Rig| {
            let host = if audition { &rig.trial } else { &rig.show };
            let last = host.sent().into_iter().rev().find_map(|m| match m {
                ToStage::Play {
                    at, offset, action, ..
                } => Some((at, offset, action)),
                _ => None,
            });
            last.unwrap()
        };
        let runs = |rig: &Rig, n| match audition {
            true => rig.auditioning(n),
            false => rig.state(n) == CueState::Running,
        };
        let near = |a: f64, b: f64| (a - b).abs() < 0.02;
        on(&mut rig, 1);
        let at = drag(&mut rig, 1, 0.7, ScrubOf::Action);
        let (from, offset, _) = plays(&rig);
        assert!(near(offset, 0.7) && from - at < 400, "{offset} {from} {at}");
        rig.act(TransportAction::Pause { cue: id(1) });
        rig.s.run(400);
        drag(&mut rig, 1, 0.3, ScrubOf::Action);
        let host = if audition { &rig.trial } else { &rig.show };
        let held = host.sent().into_iter().rev().find_map(|m| match m {
            ToStage::Pause { offset, .. } => Some(offset),
            _ => None,
        });
        assert!(near(held.unwrap(), 0.3), "{held:?}");
        let resumed = rig.s.now();
        rig.act(TransportAction::Resume { cue: id(1) });
        rig.s.run(400);
        rig.written();
        assert!(near(plays(&rig).1, 0.3));
        let sound = rig.s.channel(if audition { PHONES } else { HOUSE });
        assert!(sound[resumed as usize + 200..].iter().any(|v| *v != 0.0));
        rig.s.run(4400);
        assert!(runs(&rig, 1), "{audition}");
        rig.s.run(1200);
        assert!(!runs(&rig, 1), "{audition}: 0.7 s were left");
        // A still has no frames: its time alone is moved.
        on(&mut rig, 2);
        drag(&mut rig, 2, 0.8, ScrubOf::Action);
        assert!(near(plays(&rig).2, 0.8));
        rig.s.run(800);
        assert!(runs(&rig, 2));
        rig.s.run(1200);
        assert!(!runs(&rig, 2), "{audition}: 0.2 s were left");
        // In its second pass of a second.
        on(&mut rig, 3);
        rig.s.run(8000);
        for to in [0.6, 0.1] {
            drag(&mut rig, 3, to, ScrubOf::Pass);
            assert!(near(plays(&rig).1, to), "{:?} {to}", plays(&rig));
        }
        drag(&mut rig, 3, 1.0, ScrubOf::Pass);
        assert!(near(plays(&rig).1, 0.0), "{:?}", plays(&rig));
        rig.s.run(16_000);
        assert!(runs(&rig, 3));
    }
}

/// Panic fades and Stop All cuts the pictures of auditions with the show's, on the same sample; a
/// pause holds both.
#[test]
fn panic_stop_all_and_pause_all_reach_the_pictures_of_auditions() {
    for all in [
        TransportAction::PANIC,
        TransportAction::StopAll,
        TransportAction::PauseAll,
    ] {
        let mut rig = Rig::window(vec![text(1), text(2)]);
        start(&mut rig.s, 1);
        rig.audition_in_window(2);
        rig.act(all.clone());
        rig.s.run(BLOCK);
        rig.written();
        let last = |host: &Host| {
            (host.sent().into_iter().rev())
                .find_map(|m| match m {
                    ToStage::Stop { at, fade, .. } => Some((at, fade)),
                    ToStage::Pause { at, .. } => Some((at, 0)),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(last(&rig.show), last(&rig.trial), "{all:?}");
    }
}

/// A stop of everything takes the pictures there are from sight as it arrives, in the show and in
/// auditions, over a panic's fade or at once; they go in its turn, with the one started before it. A
/// second Escape behind the first cuts.
#[test]
fn a_stop_that_waits_its_turn_takes_the_pictures_down_at_once() {
    use TransportAction::{HardStopAll, ResetAll, StopAll};
    const PANIC: TransportAction = TransportAction::PANIC;
    for (stops, fades) in [
        (vec![PANIC], vec![800]),
        (vec![PANIC, PANIC], vec![800, 0]),
        (vec![StopAll], vec![0]),
        (vec![HardStopAll], vec![0]),
        (vec![ResetAll, PANIC], vec![0]),
    ] {
        let mut rig = Rig::window(vec![text(1), text(2), text(3)]);
        start(&mut rig.s, 1);
        rig.audition_in_window(2);
        let begin = TransportAction::Start {
            cue: id(3),
            audition: false,
        };
        let doc = Some(rig.s.control().doc_ids()[0]);
        rig.s.arrive_together(
            std::iter::once(&begin)
                .chain(&stops)
                .map(|action| Inbox::Conn {
                    doc,
                    message: ClientMessage::Transport {
                        id: openlab_core::protocol::RequestId(0),
                        action: action.clone(),
                    },
                    timing: None,
                    reply: reply_channel().0,
                })
                .collect(),
        );
        rig.s.run(BLOCK);
        rig.written();
        for host in [&rig.show, &rig.trial] {
            let first = host.plays()[0].0;
            let sent = host.sent();
            let hushes: Vec<_> = (sent.iter())
                .filter_map(|m| match m {
                    ToStage::Hush { picture, fade, .. } => Some((*picture, *fade)),
                    _ => None,
                })
                .collect();
            let want: Vec<_> = fades.iter().map(|fade| (first, *fade)).collect();
            assert_eq!(hushes, want, "{stops:?}");
            let last = |f: &dyn Fn(&ToStage) -> bool| sent.iter().rposition(f).unwrap();
            let hush = last(&|m| matches!(m, ToStage::Hush { .. }));
            let stop = last(&|m| matches!(m, ToStage::Stop { picture, .. } if *picture == first));
            assert!(hush < stop, "{stops:?}: {sent:?}");
        }
    }
}

/// A stop of everything in the middle of a GO that takes many calls takes the picture there is from sight
/// at once; the one the GO still starts never comes up, and one started after the stop does.
#[test]
fn a_picture_that_a_stopped_go_still_starts_is_never_seen() {
    use TransportAction::{HardStopAll, ResetAll, StopAll};
    const PANIC: TransportAction = TransportAction::PANIC;
    for stop in [PANIC, StopAll, HardStopAll, ResetAll] {
        let starts = |n: u128, next| {
            let target = Some(id(next));
            cue(n, CueKind::Start { target })
        };
        let mut with = text(2);
        with.continue_mode = openlab_core::ContinueMode::AutoContinue;
        // Two that start each other go on until they are cut.
        let cues = vec![text(1), with, starts(5, 6), starts(6, 5), text(3)];
        let mut rig = Rig::window(cues);
        start(&mut rig.s, 1);
        rig.s.run(BLOCK);
        start(&mut rig.s, 2);
        assert!(rig.s.control().is_behind());
        rig.act(stop.clone());
        assert!(rig.s.control().is_behind());
        rig.written();
        let first = rig.show.plays()[0].0;
        let hushed = |rig: &Rig| -> Vec<u64> {
            let of = |m: &ToStage| match m {
                ToStage::Hush { picture, .. } => Some(*picture),
                _ => None,
            };
            rig.show.sent().iter().filter_map(of).collect()
        };
        assert_eq!(hushed(&rig).first(), Some(&first), "{stop:?}");

        rig.s.run(20 * BLOCK);
        assert!(!rig.s.control().is_behind());
        rig.written();
        let out = hushed(&rig);
        let seen = |rig: &Rig| -> Vec<u64> {
            let plays = rig.show.plays().into_iter().map(|p| p.0);
            plays.filter(|p| !out.contains(p)).collect()
        };
        assert_eq!(seen(&rig), [0; 0], "{stop:?}");
        start(&mut rig.s, 3);
        rig.s.run(2 * BLOCK);
        rig.written();
        assert_eq!(seen(&rig).len(), 1, "{stop:?}");
        assert_eq!(hushed(&rig), out, "{stop:?}");
    }
}

/// The stage host of the auditions ends with the engine, with the last workspace that auditioned
/// on it, and when it was not used for long; none is left behind.
#[test]
fn no_audition_host_is_left_behind() {
    for how in ["quit", "close", "idle"] {
        // An hour that passes at once is no hang.
        let mut trial = Host::new();
        trial.answers = Duration::from_secs(1_000_000);
        let mut rig = Rig::beside(vec![text(1), text(2)], AuditionVideo::Window, trial);
        rig.audition_in_window(1);
        let (cue, audition) = (id(1), true);
        let pid = rig.trial.pids()[0];
        assert!(alive(pid));
        match how {
            "close" => {
                let doc = rig.s.control().doc_ids()[0];
                rig.s.control_mut().close_doc(doc, true).unwrap();
                rig.s.settle_media();
            }
            "idle" => {
                let stop = TransportAction::Stop {
                    cue,
                    fade_out: None,
                };
                rig.act(stop);
                rig.s.run(2 * BLOCK);
                rig.trial.clock.advance_auditions(&mut rig.s, 3600);
                rig.s.run(2 * BLOCK);
                assert!(alive(pid), "its window is open");
                assert!(matches!(rig.windows(false), Outcome::Ok(_)));
                rig.s.run(2 * BLOCK);
                rig.trial.clock.advance_auditions(&mut rig.s, 240);
                rig.s.run(2 * BLOCK);
                assert!(alive(pid), "used a moment ago");
                rig.trial.clock.advance_auditions(&mut rig.s, 120);
                rig.s.run(2 * BLOCK);
            }
            _ => {}
        }
        if how != "quit" {
            assert!(rig.s.wait_for(|_| !alive(pid)), "{how}");
            assert_eq!(rig.s.control().audition_host_pid(), None);
            assert!(rig.s.control().stage_host_pid().is_some(), "{how}");
        }
        if how == "idle" {
            rig.act(TransportAction::Start { cue, audition });
            rig.s.run(2 * BLOCK);
            assert_eq!(rig.trial.pids().len(), 2, "started again");
        }
        let Rig { s, show, trial, .. } = rig;
        drop(s);
        for pid in show.pids().into_iter().chain(trial.pids()) {
            // Each look starts a process of its own: far longer than the second a host is given.
            assert!((0..20_000).any(|_| !alive(pid)), "{how}: {pid} left");
        }
    }
}

/// Two workspaces audition on the one stage host; one closed takes its own pictures and windows
/// and leaves the other's.
#[test]
fn two_workspaces_audition_beside_each_other() {
    let mut rig = Rig::window(vec![text(1)]);
    let (mut second, mut c) = show_of(vec![text(1)], AuditionVideo::Window);
    second.id = openlab_core::WorkspaceId(Uuid::from_u128(77));
    map(&mut c, &second);
    let other = StageId(Uuid::from_u128(0x5_0003));
    second.stages = vec![Stage::new(other, "Other", 640, 360)];
    if let CueKind::Text { stage, .. } = &mut second.cue_lists[0].cues[0].kind {
        *stage = Some(other);
    }
    let one = rig.s.control().doc_ids()[0];
    let source = DocSource::Workspace(Box::new(second));
    let two = rig.s.open_doc(source).unwrap();
    rig.audition_in_window(1);
    let (cue, audition) = (id(1), true);
    rig.s
        .transport_doc(two, TransportAction::Start { cue, audition });
    rig.s.run(2 * BLOCK);
    rig.written();
    assert_eq!(rig.trial.pids().len(), 1);
    let mut titles = rig.trial.windows();
    titles.sort();
    assert_eq!(titles, ["Front", "Other"]);
    rig.s.control_mut().close_doc(one, true).unwrap();
    rig.s.run(2 * BLOCK);
    rig.written();
    assert_eq!(rig.trial.windows(), ["Other"]);
    assert_eq!(rig.s.control().audition_pictures(), 1);
    let left = rig.s.control().doc(two).unwrap();
    assert!(left.engine().is_auditioning(cue));
    let gone = |m: &&ToStage| matches!(m, ToStage::Unload { .. });
    assert_eq!(rig.trial.sent().iter().filter(gone).count(), 1);
}

/// No stage host program, or one that cannot be started: an audition in a window is skipped with a
/// notice, the rest of its sequence heard in time, and the windows cannot be shown.
#[test]
fn without_a_stage_host_program_an_audition_in_a_window_says_so() {
    for missing in [true, false] {
        let mut first = text(1);
        first.continue_mode = ContinueMode::AutoContinue;
        let tone = wav(&[0.5; 2000]);
        let cues = vec![first, audio(2, &tone, 0)];
        let (ws, mut c) = show_of(cues, AuditionVideo::Window);
        let show = Host::new();
        if !missing {
            let program = Path::new("/nonexistent/openlab-stage").to_path_buf();
            c.stage_host = Some(show.config());
            c.audition_host = Some(StageHostConfig::new(program));
        }
        let mut s = open((ws, c));
        let (cue, audition) = (id(1), true);
        s.transport(TransportAction::Start { cue, audition });
        s.run(4000);
        let told = notices(&s.take_outbound());
        assert_eq!(told, ["audition_failed"], "{missing}");
        assert!(!s.control().engine().is_auditioning(cue));
        assert!(first_nonzero(&s.channel(PHONES)).is_some(), "{missing}");
        assert!(first_nonzero(&s.channel(HOUSE)).is_none());
        let sent = s.request_id();
        let request = Request::SetAuditionWindows {
            open: true,
            every: false,
        };
        let answer = result(&s.send(ClientMessage::Request { id: sent, request }));
        if missing {
            let Outcome::Error(e) = answer else {
                panic!("{answer:?}")
            };
            assert_eq!(e.code, ErrorCode::Unsupported);
        }
        // The show's is not concerned.
        assert!(missing || s.wait_for(|c| c.stage_host_pid().is_some()));
    }
}

/// An audition on the show's own output ends when the show's stage host is lost, and its file is
/// not sent to the next one; the show's picture is, and is not taken for the cause.
#[test]
fn an_audition_on_the_shows_output_never_costs_the_show_its_picture() {
    let cues = (1..=4).map(film).collect();
    let mut rig = Rig::new(cues, AuditionVideo::Unchanged);
    for round in 1..=3 {
        if rig.state(1) != CueState::Running {
            start(&mut rig.s, 1);
        }
        let tried = round + 1;
        rig.audition(tried);
        rig.s.run(2 * BLOCK);
        assert!(rig.auditioning(tried));
        rig.lose_show();
        rig.s.run(2 * BLOCK);
        assert!(!rig.auditioning(tried));
        assert_eq!(rig.state(1), CueState::Running, "{round}");
        assert_eq!(rig.s.control().picture_trials(), 0);
        rig.written();
        let after = |m: &&ToStage| matches!(m, ToStage::Play { .. });
        let all = rig.show.gate.written();
        let from = all.iter().rposition(|l| l.contains("\"hello\"")).unwrap();
        let plays = (all[from..].iter())
            .map(|l| decode_to_stage(l.as_bytes()).unwrap())
            .filter(|m| after(&m))
            .count();
        assert_eq!(plays, 1, "the show's alone");
    }
}

/// At most sixteen cues audition at once, pictures and sounds together, and what the show has
/// opened ahead stays open.
#[test]
fn pictures_count_among_the_most_auditions_there_may_be() {
    let tone = wav(&[0.5; 8000]);
    let mut cues: Vec<Cue> = (1..=18).map(text).collect();
    cues[0] = audio(1, &tone, 0);
    cues.insert(0, text(40));
    let mut rig = Rig::window(cues);
    let primed = rig.s.control().pictures_primed();
    for n in 1..=18 {
        rig.audition(n);
    }
    rig.s.run(2 * BLOCK);
    let playing = (1..=18).filter(|n| rig.auditioning(*n)).count();
    assert_eq!(playing, 16);
    assert_eq!(rig.notices(), ["audition_failed", "audition_failed"]);
    assert_eq!(rig.s.control().pictures_primed(), primed);
}

/// A movie auditioned, paused, sought and resumed goes on in step with its sound, and clients see
/// where it is.
#[test]
fn an_auditioned_movie_pauses_and_seeks_as_in_the_show() {
    let mut rig = Rig::window(vec![film(1)]);
    rig.audition_in_window(1);
    let cue = id(1);
    rig.act(TransportAction::Pause { cue });
    rig.s.run(1000);
    rig.act(TransportAction::Seek { cue, position: 0.2 });
    rig.s.run(1000);
    let from = rig.s.channel(PHONES).len();
    rig.act(TransportAction::Resume { cue });
    rig.s.run(1000);
    rig.written();
    let (_, at) = *rig.trial.plays().last().unwrap();
    let phones = first_nonzero(&rig.s.channel(PHONES)[from..]).unwrap() + from;
    assert!((phones as u64).abs_diff(at) < 40, "{phones} {at}");
    let shown = rig
        .s
        .take_outbound()
        .into_iter()
        .rev()
        .find_map(|m| match m {
            ServerMessage::Progress { items, .. } => items.into_iter().find(|i| i.cue == cue),
            _ => None,
        });
    let position = shown.unwrap().position.unwrap();
    assert!((0.2..0.4).contains(&position), "{position}");
    rig.s.run(8000);
    assert!(!rig.auditioning(1));
    assert_eq!(rig.s.control().audition_pictures(), 0);
}

/// Audition Preview of a movie with a pre-wait and an auto-continue: at once in its window and on the
/// headphones, no next cue, the playhead where it was; stopped, it goes.
#[test]
fn an_audition_preview_shows_a_movie_at_once() {
    let mut first = film(1);
    first.pre_wait = secs(4000);
    first.continue_mode = ContinueMode::AutoContinue;
    let mut rig = Rig::window(vec![first, text(2)]);
    let (cue, audition) = (id(1), true);
    rig.act(TransportAction::Preview { cue, audition });
    rig.s.run(1000);
    rig.written();
    assert!(rig.auditioning(1) && !rig.auditioning(2));
    assert_eq!(rig.trial.plays().len(), 1);
    assert!(rig.heard(PHONES) && !rig.heard(HOUSE));
    assert_eq!(rig.s.control().engine().playhead(list_id()), Some(cue));
    rig.act(TransportAction::StopPreview { cue: Some(cue) });
    rig.s.run(1000);
    assert!(!rig.auditioning(1));
    assert_eq!(rig.s.control().audition_pictures(), 0);
}

/// The first audition in a window waits for its stage host to come up, and a sound started with it
/// waits too: both start on one sample. A movie still being probed waits for that likewise.
#[test]
fn what_starts_together_waits_for_the_window() {
    let tone = wav(&[0.5; 4000]);
    let mut sound = audio(1, &tone, 0);
    sound.continue_mode = ContinueMode::AutoContinue;
    let mut rig = Rig::window(vec![sound, text(2)]);
    rig.s.wait_for_pictures(false);
    rig.trial.gate.pause();
    rig.audition(1);
    rig.s.run(2000);
    assert!(!rig.heard(PHONES), "ahead of its picture");
    rig.trial.gate.resume();
    assert!(rig.s.wait_for(|c| c.pictures_waiting() == 0));
    rig.s.run(1000);
    rig.written();
    let (_, at) = rig.trial.plays()[0];
    assert_eq!(first_nonzero(&rig.s.channel(PHONES)), Some(at as usize));

    let path = movie();
    let mut rig = Rig::window(vec![text(1)]);
    gate(&path);
    let cue = video_cue(2, &path, json!([]));
    let at = openlab_core::Position {
        list: list_id(),
        parent: None,
        index: 1,
    };
    let auto_number = false;
    rig.command(Command::AddCue {
        at,
        cue,
        auto_number,
    });
    rig.audition(2);
    rig.s.run(500);
    assert!(rig.auditioning(2) && rig.trial.loads().is_empty());
    release(&path);
    rig.s.settle_media();
    rig.s.run(1000);
    rig.written();
    let (_, at) = rig.trial.plays()[0];
    let phones = first_nonzero(&rig.s.channel(PHONES)).unwrap() as u64;
    assert!(phones.abs_diff(at) < 40, "{phones} {at}");
}

/// A picture that fails to open in its window ends its audition alone, unbroken in the show.
#[test]
fn a_picture_that_fails_ends_its_audition_alone() {
    let mut rig = Rig::window(vec![text(1), text(2)]);
    rig.audition_in_window(1);
    rig.audition_in_window(2);
    rig.notices();
    let (picture, _) = rig.trial.loads()[0];
    let reason = "a test said so".to_owned();
    let failed = line(&FromStage::PictureFailed { picture, reason });
    rig.trial_says(failed);
    assert!(rig.s.wait_for(|c| c.audition_pictures() == 1));
    rig.s.run(BLOCK);
    assert!(!rig.auditioning(1) && rig.auditioning(2));
    assert_eq!(rig.notices(), ["video_decode_failed", "audition_failed"]);
    assert_eq!(rig.state(1), CueState::Idle);
}

/// Video cue `n` with no blend mode or effects: a crash is not put down to drawing them.
fn plain_film(n: u128) -> Cue {
    let mut cue = film(n);
    if let CueKind::Video { picture, .. } = &mut cue.kind {
        **picture = PictureLook::default();
    }
    cue
}

/// Video cue `n` of the file of `of`.
fn same_film(n: u128, of: &Cue) -> Cue {
    let mut cue = of.clone();
    cue.id = id(n);
    cue
}

/// With a picture of the show up, an auditioned file that crashes its stage host twice is not
/// opened a third time, on the show's outputs or in a window: the audition is refused with a
/// notice, the stage host stays up, and a cue of the show with that file breaks with the reason
/// instead of crashing it. A minute later it may be tried again.
#[test]
fn a_file_that_crashed_twice_auditioned_is_opened_no_more() {
    for video in [AuditionVideo::Unchanged, AuditionVideo::Window] {
        let bad = plain_film(2);
        let cues = vec![text(1), bad.clone(), same_film(3, &bad), plain_film(4)];
        let mut rig = Rig::new(cues, video);
        let window = video == AuditionVideo::Window;
        start(&mut rig.s, 1);
        for _ in 0..2 {
            rig.quiet();
            rig.audition(2);
            rig.s.run(2 * BLOCK);
            assert!(rig.auditioning(2));
            if window {
                rig.lose_trial(false);
            } else {
                rig.lose_show();
            }
            rig.s.run(2 * BLOCK);
        }
        rig.notices();
        let hosts = |rig: &Rig| (rig.show.pids().len(), rig.trial.pids().len());
        let before = hosts(&rig);
        assert_eq!(before, if window { (1, 3) } else { (3, 0) });
        for n in [2, 3] {
            rig.audition(n);
            rig.s.run(2 * BLOCK);
            assert!(!rig.auditioning(n), "opened a third time");
            let told = rig.notices();
            assert_eq!(told, ["video_unplayable", "audition_failed"]);
        }
        start(&mut rig.s, 3);
        rig.s.run(2 * BLOCK);
        assert_eq!(rig.state(3), CueState::Broken);
        assert_eq!(rig.notices(), ["video_unplayable"]);
        // Another file is not concerned.
        rig.audition(4);
        rig.s.run(2 * BLOCK);
        assert!(rig.auditioning(4));
        assert_eq!(rig.state(1), CueState::Running);
        assert_eq!(hosts(&rig), before);
        rig.s.run_until(rig.s.now() + 61 * u64::from(RATE));
        rig.audition(2);
        rig.s.run(2 * BLOCK);
        assert!(rig.auditioning(2), "never again");
    }
}

/// Crashes count by file, whoever played it: one auditioned and one in the show make two, so the
/// show's cue breaks at its first; a file the show's cue broke on is not auditioned either.
#[test]
fn a_file_has_one_count_in_the_show_and_auditioned() {
    for auditioned in [1, 0] {
        let bad = plain_film(2);
        let cues = vec![text(1), bad.clone(), same_film(3, &bad)];
        let mut rig = Rig::new(cues, AuditionVideo::Unchanged);
        start(&mut rig.s, 1);
        for _ in 0..auditioned {
            rig.quiet();
            rig.audition(3);
            rig.s.run(2 * BLOCK);
            rig.lose_show();
            rig.s.run(2 * BLOCK);
        }
        start(&mut rig.s, 2);
        for _ in auditioned..2 {
            rig.s.run(2 * BLOCK);
            assert_eq!(rig.state(2), CueState::Running);
            rig.lose_show();
        }
        rig.s.run(2 * BLOCK);
        assert_eq!(rig.state(2), CueState::Broken, "{auditioned}");
        rig.notices();
        rig.audition(3);
        rig.s.run(2 * BLOCK);
        assert!(!rig.auditioning(3));
        assert_eq!(rig.notices(), ["video_unplayable", "audition_failed"]);
        assert_eq!(rig.show.pids().len(), 3);
        assert_eq!(rig.state(1), CueState::Running);
    }
}

/// Six files auditioned on the show's outputs crash its stage host once each within a minute: each
/// time it is started again at once with the show's picture, and then after four crashes of the
/// show's own, as with no audition; at the fifth it is given its pause.
#[test]
fn auditions_never_use_up_the_restarts_of_the_shows_stage_host() {
    let cues = std::iter::once(text(1))
        .chain((2..=7).map(plain_film))
        .collect();
    let mut rig = Rig::new(cues, AuditionVideo::Unchanged);
    start(&mut rig.s, 1);
    for n in 2..=7 {
        rig.audition(n);
        rig.s.run(2 * BLOCK);
        assert!(rig.auditioning(n));
        rig.lose_show();
        rig.s.run(2 * BLOCK);
    }
    for _ in 0..4 {
        rig.lose_show();
        rig.s.run(2 * BLOCK);
    }
    assert_eq!(rig.state(1), CueState::Running);
    rig.s.control_mut().hang_stage_host();
    let off = |c: &Control| {
        (c.show_log().tail(20).iter()).any(|e| e.message.contains("stages are not shown"))
    };
    assert!(rig.s.wait_for(off));
}

/// A stage host of the auditions that comes up with no video output shows nothing: the audition
/// that started it ends with a notice, its window is not said to be open, and the next is refused,
/// one that waited for its file's probe meanwhile too.
#[test]
fn an_audition_host_with_no_video_refuses_auditions() {
    let trial = Host::new();
    let hello = line(&FromStage::Hello {
        version: LINK_VERSION,
        pid: 7,
        video: false,
        effects: false,
        memory: Some(8 << 30),
    });
    std::fs::write(trial.dir.path().join("hello"), hello).unwrap();
    let mut rig = Rig::beside(vec![text(1), text(2)], AuditionVideo::Window, trial);
    rig.s.wait_for_pictures(false);
    let late = movie();
    gate(&late);
    rig.command(Command::AddCue {
        at: openlab_core::Position {
            list: list_id(),
            parent: None,
            index: 2,
        },
        cue: video_cue(3, &late, json!([])),
        auto_number: false,
    });
    rig.audition(3);
    assert_eq!(rig.notices(), ["probe_wait"]);
    rig.audition(1);
    assert!(rig.s.wait_for(|c| c.audition_host_pid().is_some()));
    rig.s.run(2 * BLOCK);
    assert!(!rig.auditioning(1), "it runs unseen");
    assert_eq!(rig.notices(), ["audition_failed"]);
    assert!(!entry(&mut rig, stage_id()).audition_window);
    rig.audition(2);
    rig.s.run(2 * BLOCK);
    assert!(!rig.auditioning(2));
    assert_eq!(rig.notices(), ["audition_failed"]);
    assert!(rig.auditioning(3));
    release(&late);
    rig.s.settle_media();
    rig.s.run(2 * BLOCK);
    assert!(!rig.auditioning(3), "it runs unseen");
    assert_eq!(rig.notices(), ["video_unplayable", "audition_failed"]);
    let Outcome::Error(e) = rig.windows(true) else {
        panic!("windows that cannot be shown")
    };
    assert_eq!(e.code, ErrorCode::Unsupported);
    assert!(rig.trial.loads().is_empty());
    assert_eq!(rig.trial.pids().len(), 1);
}

/// A show and its copy, with the same stage ids, are open and audition on one stage: closing either
/// leaves the window of the other open.
#[test]
fn closing_a_copy_of_a_show_leaves_the_windows_of_the_other() {
    for close_first in [true, false] {
        let mut rig = Rig::window(vec![text(1)]);
        let (mut copy, mut c) = show_of(vec![text(1)], AuditionVideo::Window);
        copy.id = openlab_core::WorkspaceId(Uuid::from_u128(77));
        map(&mut c, &copy);
        let one = rig.s.control().doc_ids()[0];
        let two = (rig.s.open_doc(DocSource::Workspace(Box::new(copy)))).unwrap();
        rig.audition_in_window(1);
        let (cue, audition) = (id(1), true);
        rig.s
            .transport_doc(two, TransportAction::Start { cue, audition });
        rig.s.run(2 * BLOCK);
        rig.written();
        assert_eq!(rig.trial.windows(), ["Front"]);
        let closed = if close_first { one } else { two };
        rig.s.control_mut().close_doc(closed, true).unwrap();
        rig.s.run(2 * BLOCK);
        rig.written();
        assert_eq!(rig.trial.windows(), ["Front"], "{close_first}");
        assert!(rig.s.control().audition_window_open(stage_id()));
        assert_eq!(rig.trial.pids().len(), 1);
    }
}

/// What the auditions' stage host says of effects is logged as the auditions' own, a few lines a
/// second, and takes none of the lines the show's reports have.
#[test]
fn effects_reports_of_auditions_have_their_own_words_and_budget() {
    let mut rig = Rig::window(vec![text(1)]);
    rig.audition_in_window(1);
    let say = |state| {
        line(&FromStage::EffectsStatus {
            picture: None,
            state,
            reason: None,
        })
    };
    let (out, drawn) = (EffectsState::Unavailable, EffectsState::Drawn);
    let closed = line(&FromStage::MonitorClosed { stage: stage_id() });
    rig.trial_says(format!("{}{closed}", (say(out) + &say(drawn)).repeat(20)));
    assert!(rig.s.wait_for(|c| !c.audition_window_open(stage_id())));
    next_words(rig.show.dir.path(), say(out));
    let (stage, frame) = (stage_id(), 1);
    let card = ToStage::TestCard { stage, frame };
    rig.s.control().send_stage_picture(card);
    let lines = |c: &Control| -> Vec<String> {
        (c.show_log().tail(200).iter())
            .map(|e| e.message.clone())
            .filter(|m| m.contains("video effects"))
            .collect()
    };
    let shows = |l: &String| l.starts_with("blend modes and video effects cannot");
    assert!(
        rig.s.wait_for(|c| lines(c).iter().any(shows)),
        "{:?}",
        lines(rig.s.control())
    );
    let all = lines(rig.s.control());
    let (show, tried): (Vec<_>, Vec<_>) = all.into_iter().partition(shows);
    assert_eq!(show.len(), 1, "{show:?}");
    assert!((1..=5).contains(&tried.len()), "{tried:?}");
    let own = |l: &String| l.starts_with("audition windows: ");
    assert!(tried.iter().all(own), "{tried:?}");
}

/// An auditioned movie is exported again between the opens of its picture and its sound, the
/// audition paused meanwhile: both are opened again, as in the show, and it goes on in step.
#[test]
fn an_auditioned_movie_replaced_as_it_opens_is_opened_again() {
    let mut rig = Rig::window(vec![film(1)]);
    rig.s.wait_for_pictures(false);
    let holds = rig.trial.dir.path().join("holds");
    std::fs::write(&holds, "").unwrap();
    rig.audition(1);
    assert!(rig.s.wait_for(|c| c.audition_host_pid().is_some()));
    rig.s.run(2 * BLOCK);
    rig.act(TransportAction::Pause { cue: id(1) });
    rig.written();
    let (picture, _) = rig.trial.loads()[0];
    let file = Some(FileId(1, 2, 3));
    rig.trial_says(line(&FromStage::PictureOpened { picture, file }));
    let gate = rig.trial.gate.clone();
    let unload = encode(&ToStage::Unload { picture }).unwrap();
    let dropped = |_: &Control| gate.written().iter().any(|l| l.trim() == unload.trim());
    assert!(rig.s.wait_for(dropped), "its sound is of another file");
    rig.s.settle_media();
    rig.s.run(2 * BLOCK);
    // The second open is answered here too, once asked for: the stand-in may have read it already, and
    // what it holds back it never says.
    let (gate, load) = (rig.trial.gate.clone(), "\"type\":\"load\"");
    let twice = |_: &Control| gate.written().iter().filter(|l| l.contains(load)).count() == 2;
    assert!(rig.s.wait_for(twice), "it is opened again");
    let (picture, _) = rig.trial.loads()[1];
    rig.trial_says(line(&FromStage::PictureOpened {
        picture,
        file: None,
    }));
    assert!(rig.auditioning(1));
    rig.act(TransportAction::Resume { cue: id(1) });
    assert!(rig.s.wait_for(|c| c.pictures_waiting() == 0));
    rig.s.run(1000);
    rig.written();
    assert_eq!(rig.trial.loads().len(), 2);
    let (_, at) = rig.trial.plays()[0];
    let phones = first_nonzero(&rig.s.channel(PHONES)).unwrap() as u64;
    assert!(phones.abs_diff(at) < 40, "{phones} {at}");
}

/// Movie `n`, long enough to play on through a test's crashes.
fn long_film(n: u128) -> Cue {
    let mut cue = plain_film(n);
    if let CueKind::Video { timing, .. } = &mut cue.kind {
        timing.last_slice_play_count = openlab_core::PlayCount::Endless;
    }
    cue
}

/// A movie of the show crashes its stage host twice while a good one is auditioned there: the good
/// one is not auditioned again for now, and plays in the show. The bad one breaks at its second
/// crash with no audition beside it.
#[test]
fn a_movie_auditioned_beside_a_bad_one_of_the_show_still_plays_in_the_show() {
    let mut rig = Rig::new(vec![long_film(1), long_film(2)], AuditionVideo::Unchanged);
    start(&mut rig.s, 1);
    rig.crash_twice_beside(2);
    for _ in 0..2 {
        assert_eq!(rig.state(1), CueState::Running);
        rig.lose_show();
        rig.s.run(2 * BLOCK);
    }
    assert_eq!(rig.state(1), CueState::Broken);
    rig.notices();
    let before = rig.show.plays().len();
    start(&mut rig.s, 2);
    rig.s.run(2 * BLOCK);
    rig.written();
    assert_eq!(rig.state(2), CueState::Running, "{:?}", rig.notices());
    assert_eq!(rig.show.plays().len(), before + 1);
}

/// The reverse: the auditioned movie is the bad one. The show's plays on, is held back at no crash
/// and may be started again.
#[test]
fn a_movie_of_the_show_beside_a_bad_audition_is_not_barred() {
    let mut rig = Rig::new(vec![long_film(1), long_film(2)], AuditionVideo::Unchanged);
    start(&mut rig.s, 1);
    rig.crash_twice_beside(2);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.s.control().picture_trials(), 0);
    let (cue, fade_out) = (id(1), None);
    rig.act(TransportAction::Stop { cue, fade_out });
    rig.s.run(2 * BLOCK);
    start(&mut rig.s, 1);
    rig.s.run(2 * BLOCK);
    assert_eq!(rig.state(1), CueState::Running);
}

/// Both are bad: each breaks in the show at the second crash of its own there, the auditioned one
/// not before it has crashed the stage host alone.
#[test]
fn two_bad_movies_auditioned_and_in_the_show_each_break_by_their_own_crashes() {
    let mut rig = Rig::new(vec![long_film(1), long_film(2)], AuditionVideo::Unchanged);
    start(&mut rig.s, 1);
    rig.crash_twice_beside(2);
    for n in [1, 2] {
        if n == 2 {
            start(&mut rig.s, 2);
            rig.s.run(2 * BLOCK);
        }
        for _ in 0..2 {
            assert_eq!(rig.state(n), CueState::Running, "{n}");
            rig.lose_show();
            rig.s.run(2 * BLOCK);
        }
        assert_eq!(rig.state(n), CueState::Broken, "{n}");
    }
    assert_eq!(rig.show.pids().len(), 7);
}

/// Text cue `n`, seen with an effect.
fn seen_text(n: u128) -> Cue {
    let list = json!([{ "id": Uuid::from_u128(n), "kind": "invert", "on": true }]);
    let picture_effects = serde_json::from_value(list).unwrap();
    let look = PictureLook {
        picture_effects,
        ..PictureLook::default()
    };
    text_cue(n, look)
}

/// The show's stage host crashes, or hangs, twice as a Text cue with an effect is auditioned beside
/// one of the show with an effect: the show's stay on, and the audition is refused from then on. The
/// auditioned cue is not barred from the show. Two more with the show's alone turn effects off, as
/// they would have without auditions.
#[test]
fn an_auditioned_effect_never_turns_the_shows_effects_off() {
    for hangs in [false, true] {
        let cues = vec![seen_text(1), seen_text(2)];
        let mut rig = Rig::new(cues, AuditionVideo::Unchanged);
        let stop = |rig: &mut Rig| {
            if hangs {
                rig.hang_show();
            } else {
                rig.lose_show();
            }
            rig.s.run(2 * BLOCK);
        };
        start(&mut rig.s, 1);
        for _ in 0..2 {
            rig.quiet();
            rig.audition(2);
            rig.s.run(2 * BLOCK);
            assert!(rig.auditioning(2));
            rig.written();
            stop(&mut rig);
            assert!(rig.effects_on(), "hangs {hangs}");
            assert_eq!(rig.state(1), CueState::Running);
        }
        rig.audition(2);
        rig.s.run(2 * BLOCK);
        assert!(!rig.auditioning(2), "hangs {hangs}");
        for on in [true, false] {
            stop(&mut rig);
            assert_eq!(rig.effects_on(), on, "hangs {hangs}");
        }
        start(&mut rig.s, 2);
        rig.s.run(2 * BLOCK);
        assert_eq!(rig.state(1), CueState::Running);
        assert_eq!(rig.state(2), CueState::Running);
    }
}

/// An auditioned still with an effect has no decoder running, and may be why the show's stage host
/// crashes: a movie of the show beside it is not suspected. The movie's own crashes are, with an
/// audition up that cannot be why.
#[test]
fn a_movie_of_the_show_is_not_blamed_for_an_auditioned_effect_nor_covered_by_a_plain_one() {
    let cues = vec![long_film(1), seen_text(2), text(3)];
    let mut rig = Rig::new(cues, AuditionVideo::Unchanged);
    start(&mut rig.s, 1);
    rig.crash_twice_beside(2);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.s.control().picture_trials(), 0);
    for state in [CueState::Running, CueState::Broken] {
        rig.quiet();
        rig.audition(3);
        rig.s.run(4 * BLOCK);
        rig.written();
        assert!(rig.auditioning(3));
        rig.lose_show();
        rig.s.run(2 * BLOCK);
        assert_eq!(rig.state(1), state);
    }
}

/// Cues of the show and auditions started on one sample on a stage of the show lie in the order they
/// were started, the last on top; `load` says which are auditions.
#[test]
fn auditions_lie_among_the_shows_pictures_in_the_order_started() {
    let cues = (1..=4).map(text).collect();
    let mut rig = Rig::new(cues, AuditionVideo::Unchanged);
    let at = rig.s.now();
    start(&mut rig.s, 1);
    rig.audition(2);
    start(&mut rig.s, 3);
    rig.audition(4);
    assert_eq!(rig.s.now(), at);
    rig.s.run(4 * BLOCK);
    rig.written();
    let sent = rig.show.sent();
    let of = |id: u64| {
        (sent.iter()).find_map(|m| match m {
            ToStage::Load {
                picture,
                text: Some(text),
                guest,
                ..
            } if *picture == id => Some((text.text.clone(), *guest)),
            _ => None,
        })
    };
    let mut placed: Vec<((u64, u64), u64)> = (sent.iter())
        .filter_map(|m| match m {
            ToStage::Play { picture, place, .. } => Some((*place, *picture)),
            _ => None,
        })
        .collect();
    placed.sort_unstable();
    assert!(placed.windows(2).all(|w| w[0].0 < w[1].0), "{placed:?}");
    let order: Vec<_> = placed.iter().map(|(_, p)| of(*p).unwrap()).collect();
    let want = [(1, false), (2, true), (3, false), (4, true)];
    assert_eq!(order, want.map(|(n, guest)| (format!("cue {n}"), guest)));
}

/// An edit of its slices gives an auditioned movie's sound a new voice. A Hard Stop All or a double
/// Panic on each block around that voice's start leaves nothing sounding; a pause there holds it on
/// the sample another auditioned movie is held on, so after the resume they are still in step.
#[test]
fn a_stop_or_pause_as_an_auditioned_movies_sound_changes_voice_reaches_it() {
    let one = plain_film(1);
    let mut two = same_film(2, &one);
    let path = Path::new("levels alone");
    let CueKind::Audio { levels, .. } = audio(2, path, 1).kind else {
        panic!("another kind")
    };
    *two.kind.levels_mut().unwrap() = *levels;
    for how in ["hard stop", "panics", "pause"] {
        for blocks in 10..16 {
            let mut rig = Rig::window(vec![one.clone(), two.clone()]);
            rig.audition(1);
            rig.audition(2);
            rig.s.run(1280);
            let fields = json!({ "slices": [{ "time": 0.4, "play_count": 0 }] });
            let value = fields.as_object().cloned().unwrap();
            rig.command(Command::SetCueProperty {
                id: id(1),
                property: CueProperty::KindFields { value },
            });
            rig.s.run(blocks * BLOCK);
            assert!(rig.heard(PHONES) && rig.heard(PHONES + 1));
            if how == "pause" {
                rig.act(TransportAction::PauseAll);
                rig.s.run(10 * BLOCK);
                rig.act(TransportAction::ResumeAll);
                // The file's sound is half a second.
                rig.s.run(800);
                let last = |c| {
                    let heard = rig.s.channel(c);
                    heard[heard.len() - 64..].to_vec()
                };
                let (a, b) = (last(PHONES), last(PHONES + 1));
                assert!(a.iter().any(|x| *x != 0.0), "{blocks}: not playing");
                // But for how the decoder rounds from another place in the file.
                let near = a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-5);
                assert!(near, "{blocks} blocks after the edit: {a:?} {b:?}");
                continue;
            }
            if how == "panics" {
                rig.act(TransportAction::PANIC);
                rig.act(TransportAction::PANIC);
            } else {
                rig.act(TransportAction::HardStopAll);
            }
            let from = (rig.s.now() + BLOCK) as usize;
            rig.s.run(2400);
            for c in [PHONES, PHONES + 1] {
                let on = last_nonzero(&rig.s.channel(c)[from..]);
                assert_eq!(on, None, "{how}, {blocks} blocks after");
            }
        }
    }
}

fn path_of(cue: &Cue) -> String {
    match &cue.kind {
        CueKind::Video { media: Some(m), .. } => m.as_str().to_owned(),
        _ => String::new(),
    }
}

/// With always audition on, the picture of the next cue is open before its Audition GO, which shows
/// its first frame at once though that stage host opens nothing more; the one after it stands by
/// next. No window opens for one standing by, and the show's stage host hears nothing of it.
#[test]
fn with_always_audition_the_next_picture_is_open_before_its_audition_go() {
    let cues = vec![film(1), film(2), film(3)];
    let files: Vec<String> = cues.iter().map(path_of).collect();
    let mut rig = Rig::window(cues);
    rig.none_stands_by();
    assert!(rig.trial.pids().is_empty(), "started while it is off");
    rig.written();
    let before = rig.show.sent();
    rig.always(true);
    assert_eq!(rig.standing_by(), files[0]);
    assert!(rig.trial.plays().is_empty() && rig.trial.windows().is_empty());
    assert_eq!(rig.show.sent(), before);

    let holds = rig.trial.dir.path().join("holds");
    std::fs::write(&holds, "").unwrap();
    rig.audition_go();
    rig.s.run(2 * BLOCK);
    assert!(rig.auditioning(1));
    rig.written();
    let (first, _) = rig.trial.loads()[0];
    assert_eq!(rig.trial.plays().len(), 1, "it waited for its picture");
    assert_eq!(rig.trial.plays()[0].0, first);
    assert_eq!(rig.trial.windows(), ["Front"]);
    std::fs::remove_file(holds).unwrap();
    let mut rig = Rig::window(vec![film(1), film(2)]);
    rig.always(true);
    let first = rig.standing_by();
    rig.audition_go();
    rig.s.run(2 * BLOCK);
    assert_ne!(rig.standing_by(), first, "the next stands by");
}

/// What stands by for an audition is let go when always audition is turned off, its cue deleted, the
/// playhead moved, or pictures are auditioned elsewhere; the cue it is for then stands by instead.
#[test]
fn a_picture_standing_by_for_an_audition_is_let_go_when_it_is_not_the_next() {
    let cues = vec![film(1), film(2), film(3)];
    let files: Vec<String> = cues.iter().map(path_of).collect();
    let mut rig = Rig::window(cues);
    rig.always(true);
    assert_eq!(rig.standing_by(), files[0]);
    rig.act(TransportAction::PlayheadNext { list: list_id() });
    rig.s.run(2 * BLOCK);
    assert_eq!(rig.standing_by(), files[1]);
    rig.command(Command::RemoveCue { id: id(2) });
    rig.s.run(2 * BLOCK);
    assert_eq!(rig.standing_by(), files[2]);
    rig.set_video(AuditionVideo::Unchanged);
    rig.none_stands_by();
    rig.set_video(AuditionVideo::Window);
    assert_eq!(rig.standing_by(), files[2]);
    rig.always(false);
    rig.none_stands_by();
    rig.written();
    let sent = rig.trial.sent();
    let unloads = sent.iter().filter(|m| matches!(m, ToStage::Unload { .. }));
    assert_eq!(unloads.count(), rig.trial.loads().len());
}

/// The show's pictures come first: while one of them opens, none stands by for an audition, and one
/// that did is let go at once; it is opened again when the show has all it wants.
#[test]
fn a_picture_standing_by_for_an_audition_gives_way_to_the_shows() {
    let mut rig = Rig::window(vec![film(1), film(2)]);
    let holds = rig.show.dir.path().join("holds");
    std::fs::write(&holds, "").unwrap();
    let add = |n, index| Command::AddCue {
        at: openlab_core::Position {
            list: list_id(),
            parent: None,
            index,
        },
        cue: film(n),
        auto_number: false,
    };
    rig.command(add(3, 2));
    rig.s.settle_media();
    let opening = |c: &Control| c.pictures_primed() == (3, 2);
    assert!(rig.s.wait_for(opening));
    rig.always(true);
    rig.none_stands_by();
    assert!(rig.trial.pids().is_empty());
    // It is answered: the show rests.
    rig.lose_show_quietly(&holds);
    rig.standing_by();

    std::fs::write(&holds, "").unwrap();
    rig.command(add(4, 3));
    rig.s.settle_media();
    let opening = |c: &Control| c.pictures_primed() == (4, 3);
    assert!(rig.s.wait_for(opening));
    rig.none_stands_by();
    rig.lose_show_quietly(&holds);
    rig.standing_by();
}

/// With little graphics memory, or none that anyone can tell of, no picture stands by for an
/// audition; one is auditioned all the same.
#[test]
fn with_little_graphics_memory_no_picture_stands_by_for_an_audition() {
    for memory in [None, Some(32 << 20)] {
        let (show, trial) = (Host::with_memory(memory), Host::new());
        let mut rig = Rig::on(vec![text(1), text(2)], AuditionVideo::Window, show, trial);
        rig.always(true);
        rig.none_stands_by();
        assert!(rig.trial.pids().is_empty(), "{memory:?}");
        rig.audition_in_window(1);
        assert_eq!(rig.trial.plays().len(), 1);
    }
    // Room for the small movies, until a text of the show is up: what stands by goes.
    let show = Host::with_memory(Some(60 << 20));
    let cues = vec![film(1), text(2), film(3)];
    let mut rig = Rig::on(cues, AuditionVideo::Window, show, Host::new());
    rig.none_stands_by();
    rig.always(true);
    rig.none_stands_by();
    rig.command(Command::RemoveCue { id: id(2) });
    rig.standing_by();
    let list = list_id();
    let (index, parent, auto_number) = (2, None, false);
    let at = openlab_core::Position {
        list,
        parent,
        index,
    };
    rig.command(Command::AddCue {
        at,
        cue: text(4),
        auto_number,
    });
    rig.quiet();
    rig.none_stands_by();
}

/// A crash of the auditions' stage host with a picture standing by there costs the show nothing: it
/// is told nothing, and the picture is opened on the next one. One that was opening is not opened
/// ahead again, and the next cue's stands by no more than it would.
#[test]
fn a_crash_with_a_picture_standing_by_for_an_audition_costs_the_show_nothing() {
    let cues = vec![film(1), film(2)];
    let files: Vec<String> = cues.iter().map(path_of).collect();
    let mut rig = Rig::window(cues);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    rig.quiet();
    rig.always(true);
    assert_eq!(rig.standing_by(), files[1]);
    let before = rig.show.sent();
    rig.lose_trial(false);
    assert_eq!(rig.standing_by(), files[1]);
    let holds = rig.trial.dir.path().join("holds");
    std::fs::write(&holds, "").unwrap();
    rig.always(false);
    rig.none_stands_by();
    rig.always(true);
    assert!(rig.s.wait_for(|c| c.audition_pictures_primed() == (1, 0)));
    rig.lose_trial(false);
    rig.none_stands_by();
    rig.written();
    assert_eq!(rig.show.sent(), before);
    assert_eq!(rig.show.pids().len(), 1);
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.s.control().picture_trials(), 0);
    assert!(rig.s.control().engine().broken_cues().is_empty());
}

/// Text cue `n`, seen with an effect that a graphics card that cannot keep up costs it.
fn blurred_text(n: u128) -> Cue {
    let list = json!([{ "id": Uuid::from_u128(n), "kind": "blur", "on": true }]);
    let picture_effects = serde_json::from_value(list).unwrap();
    let look = PictureLook {
        picture_effects,
        ..PictureLook::default()
    };
    text_cue(n, look)
}

impl Rig {
    /// The app's `stop` arrives behind another message, and both have their turn.
    fn hush_behind_another(&mut self, stop: TransportAction) {
        let doc = Some(self.s.control().doc_ids()[0]);
        let list = list_id();
        let messages = [
            TransportAction::PlayheadNext { list },
            TransportAction::PlayheadPrevious { list },
            stop,
        ];
        let arrive = messages.map(|action| Inbox::Conn {
            doc,
            message: ClientMessage::Transport {
                id: openlab_core::protocol::RequestId(0),
                action,
            },
            timing: None,
            reply: reply_channel().0,
        });
        self.s.arrive_together(arrive.into());
        self.s.run(BLOCK);
        self.written();
    }

    /// The stage host of the auditions, or the show's, says that the graphics card cannot keep up
    /// with the last picture it was played; waits until the operator is told of `cues` in all.
    fn overload(&mut self, audition: bool, cues: usize) {
        self.written();
        let host = if audition { &self.trial } else { &self.show };
        let (picture, _) = *host.plays().last().unwrap();
        let text = line(&FromStage::EffectsStatus {
            picture: Some(picture),
            state: EffectsState::Overloaded,
            reason: None,
        });
        if audition {
            self.trial_says(text);
        } else {
            next_words(self.show.dir.path(), text);
            let (stage, frame) = (stage_id(), 1);
            let say = ToStage::TestCard { stage, frame };
            self.s.control().send_stage_picture(say);
        }
        let told = |c: &Control| {
            let log = c.show_log().tail(200);
            let of = |m: &str| m.contains("the graphics card cannot keep up");
            log.iter().filter(|e| of(&e.message)).count() == cues
        };
        assert!(self.s.wait_for(told));
    }
}

impl Rig {
    /// The show's stage host says that the graphics card cannot keep up with auditions drawn; what
    /// the engine has either stage host do for it.
    fn crowd(&mut self, crowd: Crowd) {
        self.markers += 1;
        let message = format!("said {}", self.markers);
        let level = LinkLevel::Info;
        let said = FromStage::Log {
            level,
            message: message.clone(),
        };
        let text = line(&FromStage::Crowded { crowd }) + &line(&said);
        next_words(self.show.dir.path(), text);
        let (stage, frame) = (stage_id(), 1);
        let say = ToStage::TestCard { stage, frame };
        self.s.control().send_stage_picture(say);
        let heard = |c: &Control| {
            let log = c.show_log().tail(200);
            log.iter().any(|e| e.message.ends_with(&message))
        };
        assert!(self.s.wait_for(heard));
        self.s.run(2 * BLOCK);
        self.written();
    }

    /// What the show's stage host was last told of auditions beside it.
    fn told_beside(&self) -> Option<bool> {
        let of = |l: &String| match decode_to_stage(l.as_bytes()).unwrap() {
            ToStage::Auditions { beside } => Some(beside),
            _ => None,
        };
        self.show.gate.written().iter().rev().find_map(of)
    }
}

/// How a stage host was told to draw auditions at less cost, in order: a picture without its costly
/// effects, or the windows slower or as ever.
fn eased(host: &Host) -> Vec<String> {
    (host.sent().iter())
        .filter_map(|m| match m {
            ToStage::ShedEffects { picture } => Some(format!("picture {picture}")),
            ToStage::MonitorRate { slow } => Some(format!("slow {slow}")),
            _ => None,
        })
        .collect()
}

/// Too much for the graphics card, an audition in a window gives way step by step: its blur, how
/// often its window is drawn, and only if that goes on the audition itself, with a notice that
/// names it. Nothing it would have started comes later, one that only sounds and the show go on,
/// and what the show's stage host has of the show stays as it was. The next Audition GO is taken
/// and goes through the same.
#[test]
fn an_audition_in_a_window_gives_way_to_the_show_step_by_step() {
    let tone = wav(&[0.5; 90_000]);
    let mut waits = text(4);
    waits.pre_wait = 0.5;
    waits.continue_mode = ContinueMode::AutoContinue;
    let mut first = blurred_text(2);
    first.continue_mode = ContinueMode::AutoContinue;
    let cues = vec![blurred_text(1), first, waits, text(5), audio(6, &tone, 0)];
    let mut rig = Rig::window(cues);
    start(&mut rig.s, 1);
    rig.s.run(2 * BLOCK);
    rig.quiet();
    rig.audition(6);
    rig.s.run(2 * BLOCK);
    assert_ne!(rig.told_beside(), Some(true));
    rig.written();
    let before = rig.show.sent();
    for round in 1..=2 {
        rig.audition_in_window(2);
        assert_eq!(rig.told_beside(), Some(true));
        assert!(rig.auditioning(4), "it waits");
        rig.notices();
        let (picture, _) = *rig.trial.plays().last().unwrap();
        let steps = [format!("picture {picture}"), "slow true".to_owned()];
        let was = eased(&rig.trial);
        let new = |rig: &Rig| eased(&rig.trial)[was.len()..].to_vec();
        rig.crowd(Crowd::Short);
        assert_eq!(new(&rig), steps[..1]);
        assert_eq!(rig.notices(), ["video_effects_overloaded"]);
        rig.crowd(Crowd::Short);
        assert_eq!(new(&rig), steps);
        rig.crowd(Crowd::Short);
        assert_eq!(new(&rig), steps, "nothing left but to end");
        assert!(rig.auditioning(2) && rig.auditioning(4));

        rig.crowd(Crowd::Long);
        let told: Vec<_> = warnings(&rig.s.take_outbound())
            .into_iter()
            .filter_map(|w| match w {
                WireWarning::Notice { code, cue, .. } => Some((code, cue)),
                _ => None,
            })
            .collect();
        let of = |n| ("audition_overloaded".to_owned(), Some(id(n)));
        assert_eq!(told, [of(2), of(4)], "round {round}");
        assert_eq!(new(&rig).last().unwrap(), "slow false");
        assert_eq!(rig.told_beside(), Some(false));
        assert_eq!(rig.s.control().audition_pictures(), 0);
        let plays = rig.trial.plays().len();
        rig.s.run(9000);
        rig.written();
        assert_eq!(rig.trial.plays().len(), plays, "started later");
        assert!(!rig.auditioning(2) && !rig.auditioning(4) && !rig.auditioning(5));
    }
    assert!(rig.auditioning(6), "it is only heard");
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.show.sent(), before);
    // Said once more, late: nothing is left to give way.
    rig.crowd(Crowd::Long);
    assert_eq!(rig.notices(), Vec::<String>::new());
}

/// The same on the show's own stage, and at once for a display that shows nothing new. A cue of
/// the show there keeps all it has.
#[test]
fn an_audition_on_the_shows_stage_gives_way_to_the_show() {
    for starved in [false, true] {
        let mut rig = Rig::new(
            vec![blurred_text(1), blurred_text(2)],
            AuditionVideo::Unchanged,
        );
        start(&mut rig.s, 1);
        rig.s.run(2 * BLOCK);
        rig.audition(2);
        rig.s.run(2 * BLOCK);
        rig.written();
        rig.notices();
        let [(show, _), (tried, _)] = rig.show.plays()[..] else {
            panic!("{:?}", rig.show.plays());
        };
        if starved {
            rig.crowd(Crowd::Starved);
        } else {
            rig.crowd(Crowd::Long);
            assert_eq!(eased(&rig.show), [format!("picture {tried}")]);
            assert_eq!(rig.notices(), ["video_effects_overloaded"]);
            assert!(rig.auditioning(2));
            rig.crowd(Crowd::Long);
        }
        assert_eq!(rig.notices(), ["audition_overloaded"]);
        assert!(!rig.auditioning(2));
        assert_eq!(rig.state(1), CueState::Running);
        let gone = |m: &ToStage, p| matches!(m, ToStage::Stop { picture, .. } | ToStage::Unload { picture } if *picture == p);
        let sent = rig.show.sent();
        assert!(sent.iter().any(|m| gone(m, tried)));
        assert!(!sent.iter().any(|m| gone(m, show)));
        rig.audition(2);
        rig.s.run(2 * BLOCK);
        assert!(rig.auditioning(2), "it is taken again");
    }
}

/// An auditioned cue edited to have no stage is drawn where it was, so it gives way as ever.
#[test]
fn an_audition_whose_cue_lost_its_stage_gives_way_to_the_show() {
    for (video, crowd) in [
        (AuditionVideo::Window, Crowd::Long),
        (AuditionVideo::Unchanged, Crowd::Starved),
    ] {
        let mut rig = Rig::new(vec![text(1), text(2)], video);
        start(&mut rig.s, 1);
        rig.audition(2);
        rig.s.run(2 * BLOCK);
        let property = CueProperty::Stage { value: None };
        rig.command(Command::SetCueProperty {
            id: id(2),
            property,
        });
        rig.s.run(2 * BLOCK);
        rig.written();
        assert!(rig.auditioning(2));
        rig.notices();
        for _ in 0..2 {
            rig.crowd(crowd);
        }
        assert!(!rig.auditioning(2), "{video:?}");
        assert_eq!(rig.notices(), ["audition_overloaded"]);
        assert_ne!(rig.told_beside(), Some(true));
        assert_eq!(rig.state(1), CueState::Running);
    }
}

/// An audition whose window the operator closed is not drawn: it is no reason, and plays on.
#[test]
fn an_audition_nobody_sees_does_not_give_way() {
    let mut rig = Rig::window(vec![blurred_text(1), blurred_text(2)]);
    start(&mut rig.s, 1);
    rig.audition_in_window(2);
    rig.close_window(stage_id());
    rig.s.run(2 * BLOCK);
    rig.written();
    assert_eq!(rig.told_beside(), Some(false));
    rig.crowd(Crowd::Starved);
    assert!(rig.auditioning(2));
    assert_eq!(eased(&rig.trial), Vec::<String>::new());
}

/// A stage host of the show that starts while an audition is in a window is told so.
#[test]
fn the_shows_next_stage_host_knows_of_the_auditions_beside_it() {
    let mut rig = Rig::window(vec![text(1), text(2)]);
    start(&mut rig.s, 1);
    rig.audition_in_window(2);
    let told = |rig: &Rig| {
        let written = rig.show.gate.written();
        written
            .iter()
            .filter(|l| l.contains("\"beside\":true"))
            .count()
    };
    assert_eq!(told(&rig), 1);
    rig.lose_show();
    rig.s.run(2 * BLOCK);
    rig.written();
    assert_eq!(told(&rig), 2);
}

/// Of each picture loaded, whether it was to go without what a card that cannot keep up costs it.
fn sheds(host: &Host) -> Vec<bool> {
    (host.sent().iter())
        .filter_map(|m| match m {
            ToStage::Load { shed, .. } => Some(*shed),
            _ => None,
        })
        .collect()
}

/// A graphics card that cannot keep up costs the cue it is said of its effects, in the show or
/// auditioned, and no other: the picture standing by for the next audition stays, has its effects
/// when its GO comes, and the other side's stage host hears nothing of it.
#[test]
fn an_overload_costs_nothing_on_the_other_side_nor_to_what_stands_by() {
    let mut rig = Rig::window((1..=3).map(blurred_text).collect());
    start(&mut rig.s, 3);
    rig.s.run(2 * BLOCK);
    rig.quiet();
    rig.always(true);
    rig.standing_by();
    let before = rig.trial.sent();
    rig.overload(false, 1);
    rig.standing_by();
    assert_eq!(rig.trial.sent(), before);

    rig.audition_go();
    rig.s.run(2 * BLOCK);
    assert!(rig.auditioning(1));
    rig.standing_by();
    rig.quiet();
    rig.written();
    let show = rig.show.sent();
    rig.overload(true, 2);
    rig.audition_go();
    rig.s.run(2 * BLOCK);
    rig.written();
    assert_eq!(rig.trial.plays().len(), 2);
    assert_eq!(sheds(&rig.trial), [false; 2]);
    // The cue standing by for the show may be another now; what plays there is as it was.
    let (playing, _) = rig.show.plays()[0];
    let of_it = |m: &&ToStage| format!("{m:?}").contains(&format!("picture: {playing},"));
    let sent = rig.show.sent();
    assert_eq!(
        sent.iter().filter(of_it).count(),
        show.iter().filter(of_it).count()
    );
    assert_eq!(rig.state(3), CueState::Running);
}

/// A stop of everything heard as it arrives takes the auditioned picture from sight and leaves the
/// one standing by, which is seen at the next Audition GO.
#[test]
fn a_hushed_stop_leaves_the_picture_standing_by_for_an_audition() {
    let mut rig = Rig::window(vec![film(1), film(2)]);
    rig.always(true);
    rig.standing_by();
    rig.audition_go();
    rig.s.run(2 * BLOCK);
    let next = rig.standing_by();
    rig.hush_behind_another(TransportAction::StopAll);
    let (first, _) = rig.trial.plays()[0];
    let hushed = |rig: &Rig| -> Vec<u64> {
        let of = |m: &ToStage| match m {
            ToStage::Hush { picture, .. } => Some(*picture),
            _ => None,
        };
        rig.trial.sent().iter().filter_map(of).collect()
    };
    assert_eq!(hushed(&rig), [first]);
    assert!(!rig.auditioning(1));
    assert_eq!(rig.standing_by(), next);

    let loads = rig.trial.loads().len();
    rig.audition_go();
    rig.s.run(2 * BLOCK);
    rig.written();
    assert!(rig.auditioning(2));
    assert_eq!(rig.trial.plays().len(), 2);
    assert_eq!(rig.trial.loads().len(), loads, "it was open already");
    assert_eq!(hushed(&rig), [first]);
}

/// A stage host started while a panic takes a picture out whose effects were left out gets it
/// without them, and out of sight before anything could show it anew.
#[test]
fn a_new_stage_host_gets_a_hushed_picture_without_the_effects_it_lost() {
    let mut rig = Rig::window(vec![blurred_text(1)]);
    let setting = WorkspaceSetting::PanicDuration { value: 60.0 };
    rig.command(Command::SetWorkspaceSetting { setting });
    start(&mut rig.s, 1);
    rig.s.run(2 * BLOCK);
    rig.overload(false, 1);
    rig.hush_behind_another(TransportAction::PANIC);
    let before = rig.show.sent().len();
    rig.lose_show();
    rig.quiet();
    rig.written();
    let sent = rig.show.sent().split_off(before);
    let (picture, _) = rig.show.plays()[0];
    let of_it: Vec<&str> = (sent.iter())
        .filter_map(|m| match m {
            ToStage::Load {
                picture: p, shed, ..
            } if *p == picture => {
                assert!(*shed, "with its effects");
                Some("load")
            }
            ToStage::Play { picture: p, .. } if *p == picture => Some("play"),
            ToStage::Hush { picture: p, .. } if *p == picture => Some("hush"),
            ToStage::Stop { picture: p, .. } if *p == picture => Some("stop"),
            _ => None,
        })
        .collect();
    assert_eq!(of_it, ["load", "play", "hush", "stop"]);
}

/// Every stage host is told while a show runs, for the system not to slow it down: Show Mode comes on -> both
/// are told, one started later as it starts, and off again once nothing runs.
#[test]
fn every_stage_host_is_told_while_a_show_runs() {
    let mut r = Rig::window(vec![text(1)]);
    let show_mode = |r: &mut Rig, on| {
        let id = r.s.request_id();
        let request = Request::SetShowMode { on };
        let done = result(&r.s.send(ClientMessage::Request { id, request }));
        assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
        r.s.tick();
    };
    r.written();
    assert!(r.show.told_show_on().is_empty(), "nothing runs");
    show_mode(&mut r, true);
    r.written();
    assert_eq!(r.show.told_show_on(), [true]);
    assert!(matches!(r.windows(true), Outcome::Ok(_)));
    assert!(r.s.wait_for(|c| c.audition_host_pid().is_some()));
    r.written();
    assert_eq!(r.trial.told_show_on(), [true]);
    r.lose_trial(false);
    r.written();
    assert_eq!(r.trial.told_show_on(), [true, true]);
    show_mode(&mut r, false);
    r.written();
    assert_eq!(r.show.told_show_on(), [true, false]);
    assert_eq!(r.trial.told_show_on(), [true, true, false]);
}

/// An auditioned playlist crosses its pictures in the windows as the show does on its stages: from
/// before the first play, both ways; the show's stage host is told nothing of it.
#[test]
fn an_auditioned_playlist_crosses_its_pictures_in_the_window() {
    let children = vec![plain_film(10), plain_film(11)];
    let crossfade = openlab_core::PlaylistCrossfade {
        on: true,
        duration: 0.5,
        ..Default::default()
    };
    let kind = CueKind::Group {
        crossfade: Box::new(crossfade),
        mode: openlab_core::GroupMode::Playlist {
            loop_: false,
            shuffle: false,
        },
        children,
    };
    let mut r = Rig::window(vec![cue(1, kind)]);
    r.audition_in_window(1);
    r.s.run(u64::from(RATE));
    r.written();
    let crosses = |m: &ToStage| matches!(m, ToStage::Cross { .. });
    assert!(!r.show.sent().iter().any(crosses));
    let sent = r.trial.sent();
    let plays = r.trial.plays();
    assert_eq!(plays.len(), 2, "{plays:?}");
    for (n, &(picture, at)) in plays.iter().enumerate() {
        let of_it: Vec<&ToStage> = (sent.iter())
            .filter(|m| match m {
                ToStage::Cross { picture: p, .. } | ToStage::Play { picture: p, .. } => {
                    *p == picture
                }
                _ => false,
            })
            .collect();
        let ToStage::Cross {
            at: from,
            rise,
            fall,
            ..
        } = of_it[0]
        else {
            panic!("{of_it:?}")
        };
        assert_eq!((*from, rise.value(at), fall.value(at)), (at, 0.0, 1.0));
        assert!((rise.value(at + 2000) - 0.5).abs() < 1e-6);
        let Some(ToStage::Cross { fall, .. }) = of_it.iter().rev().find(|m| crosses(m)) else {
            panic!("{of_it:?}")
        };
        // Down over the second half of its second, the last one too.
        if n == 0 {
            assert!((fall.value(at + 6000) - 0.5).abs() < 1e-6);
            assert_eq!(fall.value(at + 8000), 0.0);
        }
    }
}
