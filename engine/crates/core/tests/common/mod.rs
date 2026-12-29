// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    dead_code
)]

//! Builders for small test workspaces.

pub mod qlab_archive;

use openlab_core::*;
use uuid::Uuid;

/// Runs `check` on each of `cases`, shared out over the processors: for thousands of cases that are
/// slow one after the other in a debug build. A check that fails fails the test.
pub fn on_every_processor<T: Sync>(cases: &[T], check: impl Fn(&T) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(case) =
                    cases.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    check(case);
                }
            });
        }
    });
}

pub fn cue_id(n: u128) -> CueId {
    CueId(Uuid::from_u128(n))
}

pub fn patch_id(n: u128) -> PatchId {
    PatchId(Uuid::from_u128(n))
}

pub fn net_id(n: u128) -> NetworkPatchId {
    NetworkPatchId(Uuid::from_u128(n))
}

/// Never a cue's id too: a target may be either, and the cue comes first.
pub fn list_id(n: u128) -> CueListId {
    CueListId(Uuid::from_u128(1 << 100 | n))
}

pub fn cue(n: u128, kind: CueKind) -> Cue {
    Cue {
        id: cue_id(n),
        number: None,
        name: String::new(),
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
            midi: Default::default(),
            hotkey: None,
            hotkey_enabled: true,
            wall_clock: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: openlab_core::FadeAndStopOthers::default(),
        duck_others: openlab_core::DuckOthers::default(),
        cart_position: None,
        kind,
    }
}

pub fn numbered(n: u128, number: &str, kind: CueKind) -> Cue {
    Cue {
        number: Some(number.into()),
        ..cue(n, kind)
    }
}

pub fn no_fade() -> FadeSpec {
    FadeSpec {
        duration: 0.0,
        curve: FadeCurve::Linear,
    }
}

/// Audio cue on patch 1 (which [`workspace`] provides).
pub fn audio() -> CueKind {
    CueKind::Audio {
        fade_shape: None,
        media: Some(MediaRef::new("media/a.wav")),
        patch: patch_id(1),
        start_time: 0.0,
        end_time: None,
        fade_in: no_fade(),
        fade_out: no_fade(),
        slices: vec![],
        last_slice_play_count: 1.into(),
        levels: Box::new(CueLevels {
            master_db: 0.0,
            outputs: vec![out(0.0), out(0.0)],
            crosspoints: vec![],
            gangs: vec![],
            input_db: vec![],
            trim_db: 0.0,
            output_trim_db: vec![],
        }),
        preload: false,
        rate: 1.0,
        preserve_pitch: false,
        effects: Default::default(),
    }
}

pub fn input_id(n: u128) -> InputPatchId {
    InputPatchId(Uuid::from_u128(n))
}

/// A Mic cue on input patch 1's channels 1 and 2, through output patch 1, until stopped.
pub fn mic() -> CueKind {
    CueKind::Mic {
        input_patch: Some(input_id(1)),
        channels: 2,
        first_channel: 1,
        patch: Some(patch_id(1)),
        duration: 0.0,
        levels: Box::new(CueLevels {
            master_db: 0.0,
            outputs: vec![out(0.0), out(0.0)],
            crosspoints: vec![
                Crosspoint {
                    input: 0,
                    output: 0,
                    db: 0.0,
                    mute: false,
                },
                Crosspoint {
                    input: 1,
                    output: 1,
                    db: 0.0,
                    mute: false,
                },
            ],
            gangs: vec![],
            input_db: vec![],
            trim_db: 0.0,
            output_trim_db: vec![],
        }),
        effects: Default::default(),
    }
}

/// Input patch 1, "Band", on the input device "USB Interface".
pub fn input_patch() -> InputPatch {
    InputPatch {
        id: input_id(1),
        name: "Band".into(),
        device: InputDevice::Named {
            name: "USB Interface".into(),
        },
    }
}

pub fn stage_id(n: u128) -> StageId {
    StageId(Uuid::from_u128(n))
}

/// Video cue on stage 1 (which a test adds to the workspace: [`workspace`] has no stage).
pub fn video() -> CueKind {
    CueKind::Video {
        picture: Default::default(),
        media: Some(MediaRef::new("media/v.mov")),
        stage: Some(stage_id(1)),
        duration: None,
        geometry: Default::default(),
        timing: Default::default(),
        sound: Default::default(),
    }
}

/// A Text cue on stage 1 with the default text and style.
pub fn text() -> CueKind {
    CueKind::Text {
        picture: Default::default(),
        stage: Some(stage_id(1)),
        geometry: Default::default(),
        style: Default::default(),
    }
}

/// A new Timecode cue as the app makes one (QLab 5 manual p. 378) on patch 1, output `channel`.
pub fn timecode(channel: u16) -> CueKind {
    CueKind::Timecode {
        patch: patch_id(1),
        channel,
        rate: TimecodeRate::Fps29_97Nd,
        start_frame: NEW_TIMECODE_START_FRAME,
        end_frame: Some(NEW_TIMECODE_END_FRAME),
    }
}

pub fn fade(target: u128) -> CueKind {
    CueKind::Fade {
        picture_effects: Default::default(),
        target: Some(cue_id(target)),
        duration: 5.0,
        curve: Default::default(),
        levels: FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: Some(SILENCE_DB),
            output_db: vec![],
            crosspoints: vec![],
        },
        stop_target_when_done: true,
        mode: Default::default(),
        geometry: Default::default(),
        path: Default::default(),
        patch_levels: Default::default(),
        rate: Default::default(),
        target_patch: None,
        target_type: Default::default(),
        effects: Default::default(),
    }
}

pub fn out(db: f64) -> CueOutput {
    CueOutput { db, mute: false }
}

pub fn patch_output() -> PatchOutput {
    PatchOutput {
        name: String::new(),
        level_db: 0.0,
        mute: false,
        polarity_inverted: false,
        chain: Default::default(),
    }
}

pub fn patch(n: u128, outputs: usize) -> OutputPatch {
    OutputPatch {
        crosspoints: Vec::new(),
        device_outputs: Vec::new(),
        id: patch_id(n),
        name: "Main".into(),
        master_db: 0.0,
        outputs: vec![patch_output(); outputs],
    }
}

pub fn group(children: Vec<Cue>) -> CueKind {
    CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children,
    }
}

/// One cue list (id 1) holding `cues`, output patch 1 and network patch 1.
pub fn workspace(cues: Vec<Cue>) -> Workspace {
    Workspace {
        midi_patches: Vec::new(),
        input_patches: Vec::new(),
        id: WorkspaceId(Uuid::from_u128(1)),
        name: "Test".into(),
        settings: WorkspaceSettings {
            midi_controls: Default::default(),
            log_midi_in: false,
            log_midi_out: false,
            audition: openlab_core::AuditionOutputs::default(),
            min_go_interval: 0.0,
            panic_duration: 5.0,
            osc_access: openlab_core::OscAccess::default(),
            output_max_db: 12.0,
            output_min_db: -60.0,
            hotkeys: TransportHotkeys::default(),
            osc_controls: Default::default(),
            auto_number_increment: 1.0,
            new_cues_auto_load: false,
            auto_number_new_cues: true,
            lock_playhead: true,
            go_needs_key_up: false,
            autosave: true,
            backup_automatically: true,
            backup_before_saving: true,
            rotate_backups: true,
            osc_port: 53000,
            osc_text_port: 53535,
            active_cues_newest_top: false,
            osc_enabled: true,
            copy_media_on_add: true,
            log_osc_in: false,
            log_osc_out: false,
            cue_list_row_size: Default::default(),
            cart_tile_size: Default::default(),
            toolbox_order: Vec::new(),
            open_cue: None,
            open_cue_on: false,
            close_cue: None,
            close_cue_on: false,
            cue_templates: Default::default(),
        },
        patches: vec![patch(1, 2)],
        network_patches: vec![NetworkPatch {
            id: net_id(1),
            name: "Desk".into(),
            host: "127.0.0.1".into(),
            port: 53000,
            protocol: NetworkProtocol::Udp,
            interface: None,
            message: Default::default(),
        }],
        routes: Vec::new(),
        stages: Vec::new(),
        show_mode: false,
        cue_lists: vec![CueList {
            number: None,
            id: list_id(1),
            name: "Main".into(),
            cues,
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        }],
    }
}

/// A current-version show file containing `workspace` exactly as given, bypassing the
/// checks in `save_show`.
pub fn show_text(workspace: &Workspace) -> String {
    format!(
        "{{\"format_version\": {FORMAT_VERSION}, \"workspace\": {}}}",
        serde_json::to_string(workspace).unwrap()
    )
}

/// Calls `handle` as the binary must: `model_changed` before the first call
/// after any change to the workspace, and again at once while something waits for its turn. Checks
/// that the engine never caught an unsignalled change.
pub fn handle_as_binary(
    engine: &mut CueEngine,
    ws: &Workspace,
    last: &mut Option<Workspace>,
    input: Input,
    now: SampleTime,
) -> Vec<Action> {
    if last.as_ref() != Some(ws) {
        engine.model_changed();
        *last = Some(ws.clone());
    }
    let out = handle_all(engine, ws, input, now);
    assert_eq!(engine.unsignalled_model_changes(), 0);
    out
}

/// `handle`, and again at once while something waits for its turn, as the binary does.
pub fn handle_all(
    engine: &mut CueEngine,
    ws: &Workspace,
    input: Input,
    now: SampleTime,
) -> Vec<Action> {
    let mut out = engine.handle(ws, input, now);
    while engine.is_behind() {
        out.extend(engine.handle(ws, Input::Tick, now));
        assert!(
            out.len() < 4 * CHAIN_WORK,
            "a cycle goes on: {:?}",
            out.get(out.len() - 24..)
        );
    }
    out
}

/// Case count of a property: `default`, or `OPENLAB_PROP_CASES` for a long sweep, e.g.
/// `OPENLAB_PROP_CASES=5000 cargo test --release -p openlab-core --test commands_prop`.
pub fn prop_cases(default: u32) -> u32 {
    std::env::var("OPENLAB_PROP_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

// ---- Cue-engine rig, shared by the `cue_engine*` test files ----

/// Sample rate of every cue-engine test: one frame is one millisecond.
pub const RATE: u32 = 1000;

pub fn id(n: u128) -> CueId {
    cue_id(n)
}

/// The cue list [`workspace`] builds.
pub fn list() -> CueListId {
    list_id(1)
}

pub fn memo(n: u128) -> Cue {
    cue(n, CueKind::Memo)
}

pub fn wait(n: u128, seconds: f64) -> Cue {
    cue(n, CueKind::Wait { duration: seconds })
}

/// A silent cue whose action lasts `seconds` with a post-wait of its own: a Fade cue on
/// `target`, a cue that is not running (it runs its duration, changes nothing and warns
/// `target_not_running`). A Wait cue cannot serve: its post-wait is its duration.
pub fn timer(n: u128, target: u128, seconds: f64) -> Cue {
    let mut c = cue(n, fade(target));
    if let CueKind::Fade { duration, .. } = &mut c.kind {
        *duration = seconds;
    }
    c
}

pub fn sound(n: u128) -> Cue {
    cue(n, audio())
}

/// Sets pre-wait, post-wait and continue mode.
pub fn timed(mut c: Cue, pre: f64, post: f64, mode: ContinueMode) -> Cue {
    c.pre_wait = pre;
    c.post_wait = post;
    c.continue_mode = mode;
    c
}

pub fn changes(actions: &[Action], n: u128) -> Vec<(CueState, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StateChanged { cue, state, at } if *cue == id(n) => Some((*state, *at)),
            _ => None,
        })
        .collect()
}

pub fn warnings(actions: &[Action]) -> Vec<EngineWarning> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Warning(w) => Some(w.clone()),
            _ => None,
        })
        .collect()
}

pub fn starts(actions: &[Action]) -> Vec<(CueId, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StateChanged {
                cue,
                state: CueState::PreWaiting,
                at,
            } => Some((*cue, *at)),
            _ => None,
        })
        .collect()
}

/// The cues that operators' GOs are told to have started, and whether among the auditions. Each is told
/// before anything else of its cue.
pub fn gone(actions: &[Action]) -> Vec<(CueId, bool)> {
    let told = |(at, a): (usize, &Action)| match a {
        Action::Went { cue, audition, .. } => {
            assert!(
                (actions[..at].iter())
                    .all(|a| !matches!(a, Action::StateChanged { cue: c, .. } if c == cue))
            );
            Some((*cue, *audition))
        }
        _ => None,
    };
    actions.iter().enumerate().filter_map(told).collect()
}

pub fn voice_starts(actions: &[Action]) -> Vec<(CueId, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StartVoice { cue, at, .. } => Some((*cue, *at)),
            _ => None,
        })
        .collect()
}

pub fn voice_stops(actions: &[Action]) -> Vec<(CueId, SampleTime, Option<StopFade>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StopVoice { cue, at, fade, .. } => Some((*cue, *at, *fade)),
            _ => None,
        })
        .collect()
}

/// A workspace and a `CueEngine` driven the way the binary drives them (`handle_as_binary`),
/// with a helper per input. Files add their own helpers in an `impl Rig` block.
pub struct Rig {
    pub ws: Workspace,
    pub engine: CueEngine,
    /// The workspace as the engine last saw it (see `handle_as_binary`).
    pub last: Option<Workspace>,
    /// Also check the engine's problem cache against a rebuild after every input.
    pub check_cache: bool,
}

impl Rig {
    /// One list holding `cues`, no lookahead, seed 1, a tick at 0.
    pub fn new(cues: Vec<Cue>) -> Self {
        Self::with_lookahead(cues, 0)
    }

    pub fn with_lookahead(cues: Vec<Cue>, lookahead: SampleTime) -> Self {
        Self::with_config(cues, EngineConfig::new(RATE, lookahead, 1).unwrap())
    }

    pub fn seeded(cues: Vec<Cue>, seed: u64) -> Self {
        Self::with_config(cues, EngineConfig::new(RATE, 0, seed).unwrap())
    }

    pub fn with_config(cues: Vec<Cue>, config: EngineConfig) -> Self {
        Self::on(workspace(cues), config)
    }

    /// Like `new`, and the problem cache is checked after every input.
    pub fn checked(cues: Vec<Cue>) -> Self {
        let mut rig = Self::new(cues);
        rig.check_cache = true;
        rig
    }

    /// Like `new`, with a one-second panic fade (the default is five).
    pub fn panicking(cues: Vec<Cue>) -> Self {
        Self::panicking_with(cues, 0)
    }

    pub fn panicking_with(cues: Vec<Cue>, lookahead: SampleTime) -> Self {
        let mut ws = workspace(cues);
        ws.settings.panic_duration = 1.0;
        Self::on(ws, EngineConfig::new(RATE, lookahead, 1).unwrap())
    }

    pub fn on(ws: Workspace, config: EngineConfig) -> Self {
        let mut rig = Self {
            ws,
            engine: CueEngine::new(config),
            last: None,
            check_cache: false,
        };
        rig.tick(0);
        rig
    }

    pub fn at(&mut self, now: SampleTime, input: Input) -> Vec<Action> {
        let out = handle_as_binary(&mut self.engine, &self.ws, &mut self.last, input, now);
        if self.check_cache {
            self.engine.verify_problem_cache(&self.ws).unwrap();
        }
        out
    }

    pub fn tick(&mut self, now: SampleTime) -> Vec<Action> {
        self.at(now, Input::Tick)
    }

    pub fn go(&mut self, now: SampleTime) -> Vec<Action> {
        self.at(now, Input::Go { list: list() })
    }

    pub fn start(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::Start { cue: id(n) })
    }

    pub fn pause(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::Pause { cue: id(n) })
    }

    pub fn resume(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::Resume { cue: id(n) })
    }

    pub fn stop(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(
            now,
            Input::Stop {
                cue: id(n),
                fade_out: None,
            },
        )
    }

    pub fn ended(&mut self, now: SampleTime, n: u128, at: SampleTime) -> Vec<Action> {
        let run = self.run(n);
        self.at(
            now,
            Input::ActionEnded {
                cue: id(n),
                run,
                at,
            },
        )
    }

    pub fn failed(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        let run = self.run(n);
        self.at(
            now,
            Input::ActionFailed {
                cue: id(n),
                run,
                reason: BrokenReason::StreamFailed,
            },
        )
    }

    pub fn set_playhead(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(
            now,
            Input::SetPlayhead {
                list: list(),
                cue: Some(id(n)),
            },
        )
    }

    pub fn run(&self, n: u128) -> RunId {
        self.engine.run_of(id(n)).unwrap()
    }

    pub fn state(&self, n: u128) -> CueState {
        self.engine.state(id(n))
    }

    pub fn playhead(&self) -> Option<CueId> {
        self.engine.playhead(list())
    }

    pub fn release(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::TriggerReleased { cue: id(n) })
    }

    pub fn preview(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::Preview { cue: id(n) })
    }

    pub fn stop_preview(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::StopPreview { cue: Some(id(n)) })
    }

    pub fn problems(&self, n: u128) -> Vec<CueProblem> {
        self.engine.problems(id(n)).to_vec()
    }

    pub fn level(&self, n: u128, param: LevelParam, at: SampleTime) -> Option<f32> {
        self.engine.fade_level(id(n), param, at)
    }

    pub fn cues_mut(&mut self) -> &mut Vec<Cue> {
        &mut self.ws.cue_lists[0].cues
    }

    /// A cue (or group child) of the first list, to edit in place.
    pub fn find_mut(&mut self, n: u128) -> &mut Cue {
        fn find(cues: &mut [Cue], id: CueId) -> Option<&mut Cue> {
            for c in cues {
                if c.id == id {
                    return Some(c);
                }
                if let CueKind::Group { children, .. } = &mut c.kind
                    && let Some(found) = find(children, id)
                {
                    return Some(found);
                }
            }
            None
        }
        find(&mut self.ws.cue_lists[0].cues, id(n)).unwrap()
    }
}

// ---- Effects (AUD-16) ----

pub fn effect_id(n: u128) -> EffectId {
    EffectId(Uuid::from_u128(n))
}

/// Effects as a file holds them.
pub fn effects(json: serde_json::Value) -> Effects {
    serde_json::from_value(json).unwrap()
}

/// Effect `n`, a delay of `time` ms, the rest at its defaults.
pub fn delay(n: u128, time: f64) -> serde_json::Value {
    serde_json::json!({
        "id": effect_id(n), "on": true, "kind": "delay", "params": { "time": time },
    })
}

pub fn set_effects(kind: &mut CueKind, new: Effects) {
    match kind {
        CueKind::Audio { effects, .. } | CueKind::Mic { effects, .. } => *effects = new,
        CueKind::Fade { effects, .. } => **effects = new,
        CueKind::Video { sound, .. } => sound.effects = new,
        other => panic!("{other:?}"),
    }
}

/// Effect `n` of a picture, of `kind`, with these `params`; in a Fade cue `ticks` are the
/// numbers it moves.
pub fn picture_effect(
    n: u128,
    kind: &str,
    params: serde_json::Value,
    ticks: &[&str],
) -> serde_json::Value {
    serde_json::json!({ "id": effect_id(n), "kind": kind, "params": params, "fade": ticks })
}

pub fn set_picture_effects(kind: &mut CueKind, new: Effects) {
    match kind {
        CueKind::Video { picture, .. } | CueKind::Text { picture, .. } => {
            picture.picture_effects = new;
        }
        CueKind::Fade {
            picture_effects, ..
        } => **picture_effects = new,
        other => panic!("{other:?}"),
    }
}

/// An Audio cue whose sound goes through delay 1.
pub fn echoing(n: u128) -> Cue {
    let mut c = sound(n);
    set_effects(&mut c.kind, effects(serde_json::json!([delay(1, 350.0)])));
    c
}

/// What the tails did: `(cue, sounding, at)`.
pub fn tail_changes(actions: &[Action]) -> Vec<(CueId, bool, SampleTime)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::TailChanged { cue, tailing, at } => Some((*cue, *tailing, *at)),
            _ => None,
        })
        .collect()
}

/// Whether each `StopVoice` lets its voice ring: `(run, at, fade frames, ring)`.
pub fn rings(actions: &[Action]) -> Vec<(RunId, SampleTime, Option<SampleTime>, bool)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::StopVoice {
                run,
                at,
                fade,
                ring,
                ..
            } => Some((*run, *at, fade.map(|f| f.frames), *ring)),
            _ => None,
        })
        .collect()
}

impl Rig {
    pub fn tail_began(&mut self, now: SampleTime, n: u128, run: RunId) -> Vec<Action> {
        let (cue, at) = (id(n), now);
        self.at(now, Input::TailBegan { cue, run, at })
    }

    pub fn tail_ended(&mut self, now: SampleTime, n: u128, run: RunId) -> Vec<Action> {
        let (cue, at) = (id(n), now);
        self.at(now, Input::TailEnded { cue, run, at })
    }

    pub fn hard_stop(&mut self, now: SampleTime, n: u128) -> Vec<Action> {
        self.at(now, Input::HardStop { cue: id(n) })
    }

    /// Starts cue `n` on `now`, stops it 100 samples later and hears that it rings.
    pub fn ringing(&mut self, now: SampleTime, n: u128) -> RunId {
        self.start(now, n);
        let run = self.run(n);
        self.stop(now + 100, n);
        self.tail_began(now + 100, n, run);
        assert!(self.engine.is_tailing(id(n)));
        run
    }
}
