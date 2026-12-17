// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// The stage host draws with Metal on macOS only; elsewhere it has no video output (its own
// unit tests cover that).
#![cfg(target_os = "macos")]

//! Stages on the real engine (VID-01, VID-02, VID-12): the engine's control loop on the offline
//! driver runs the real stage host (`openlab-stage`, test-support build) offscreen on virtual
//! displays, and a test reads what a stage shows back from the GPU: the test card's
//! frame-number barcode and a few point colours. No window opens, nothing is compared with a
//! stored image, and waits are hang guards, not timings.

#[path = "../../engine/tests/show/mod.rs"]
mod show;

use std::path::PathBuf;
use std::time::Duration;

use openlab_core::protocol::{
    ClientMessage, ErrorCode, Outcome, Request, ResultData, RouteEntry, ServerMessage, StageEntry,
    TransportAction,
};
use openlab_core::stage_link::{Display, LINK_VERSION, RouteState, ToStage, decode_to_stage};
use openlab_core::{
    DisplayChoice, OutputRoute, Region, RegionId, RouteId, Stage, StageId, Workspace,
};
use openlab_engine::control::ControlConfig;
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::stage::{BACKLOG_LINES, StageHostConfig, WriterGate};
use show::*;
use uuid::Uuid;

const STAGE_HOST: &str = env!("CARGO_BIN_EXE_openlab-stage");

fn stage_id(n: u128) -> StageId {
    StageId(Uuid::from_u128(0x5_0000 + n))
}

/// Stage `n`'s own route: each test stage has one region covering it, sent to a route of its
/// size with the same number (`with_stages` makes the routes).
fn route_id(n: u128) -> RouteId {
    RouteId(Uuid::from_u128(0x5_0000 + n))
}

/// A 1920 x 1080 stage that keeps black between cues, its one region on route `n`.
fn stage(n: u128) -> Stage {
    stage_sized(n, 1920, 1080)
}

/// Stage `n` of `width` x `height` keeping black, its one region covering it on route `n`.
fn stage_sized(n: u128, width: u32, height: u32) -> Stage {
    let mut s = Stage::new(stage_id(n), format!("Stage {n}"), width, height);
    s.keep_black = true;
    s.regions = vec![Region::whole(
        RegionId(Uuid::from_u128(0x5_0000 + n)),
        Some(route_id(n)),
        width,
        height,
    )];
    s
}

/// How long a test's stage host may take to start (`hello`) and to answer a ping: far beyond
/// any machine's slowness (shipped 20 s and 5 s; a CI virtual machine's graphics and media
/// frameworks have stalled for seconds). The tests that mean to kill one move a hand clock,
/// set a short limit or kill it.
const SLOW_MACHINE: Duration = Duration::from_secs(120);
/// The offline driver's waits for the stage host: past a start at its `hello` limit.
const SETTLE: Duration = Duration::from_secs(150);

fn host_config(args: &[&str]) -> StageHostConfig {
    let mut c = StageHostConfig::new(PathBuf::from(STAGE_HOST));
    c.args = args.iter().map(|a| (*a).to_owned()).collect();
    c.answer_within = SLOW_MACHINE;
    c
}

/// Two virtual displays, drawn offscreen.
fn virtual_host() -> StageHostConfig {
    let mut c = host_config(&["--virtual-displays", "V1:1920x1080,V2:1280x720"]);
    c.hello_within = SLOW_MACHINE;
    c
}

/// An offline show of `ws` on `c` whose waits for the stage host are [`SETTLE`] long.
fn show_patient(ws: Workspace, c: ControlConfig) -> OfflineShow {
    let mut s = OfflineShow::new(ws, mixer_config(), c).unwrap();
    s.set_settle_timeout(SETTLE);
    s.settle_media();
    s
}

fn mapping(display: &str) -> DisplayChoice {
    DisplayChoice {
        display: display.into(),
        name: format!("Virtual {display}"),
        width: 1920,
        height: 1080,
        partial: None,
    }
}

/// A show of `ws` with the stage host `host`, `stage 1` shown on `display` if given.
fn stage_show(ws: Workspace, host: StageHostConfig, display: Option<&str>) -> OfflineShow {
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    if let Some(d) = display {
        c.machine
            .set_route_display(ws.id, route_id(1), Some(mapping(d)))
            .unwrap();
    }
    let mut s = show_patient(ws, c);
    s.settle_stages();
    assert_eq!(s.stalls(), 0, "the stage host did not settle");
    s
}

/// A workspace of `cues` and `stages`, with a route for each region's route, sized as its
/// stage (so each region fills its route one stage pixel per route pixel), filling its display.
fn with_stages(cues: Vec<openlab_core::Cue>, stages: Vec<Stage>) -> Workspace {
    let mut ws = workspace(cues);
    for stage in &stages {
        for region in &stage.regions {
            if let Some(id) = region.route
                && !ws.routes.iter().any(|r| r.id == id)
            {
                let n = id.0.as_u128() - 0x5_0000;
                let route = OutputRoute::new(id, format!("Output {n}"), stage.width, stage.height);
                ws.routes.push(route);
            }
        }
    }
    ws.stages = stages;
    ws
}

fn request(s: &mut OfflineShow, request: Request) -> Outcome {
    let id = s.request_id();
    let replies = s.send_until(ClientMessage::Request { id, request }, |c| {
        c.stages_settled()
    });
    replies
        .into_iter()
        .find_map(|m| match m {
            ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no answer to request {id:?}"))
}

fn ok_data(outcome: Outcome) -> Option<ResultData> {
    match outcome {
        Outcome::Ok(body) => body.data,
        Outcome::Error(e) => panic!("refused: {e:?}"),
    }
}

fn mappings(s: &mut OfflineShow) -> Vec<RouteEntry> {
    route_displays(s).0
}

fn route_displays(s: &mut OfflineShow) -> (Vec<RouteEntry>, Vec<StageEntry>) {
    match ok_data(request(s, Request::ListRouteDisplays)) {
        Some(ResultData::RouteDisplays { routes, stages }) => (routes, stages),
        other => panic!("{other:?}"),
    }
}

fn displays(s: &mut OfflineShow) -> (Vec<Display>, Option<bool>) {
    match ok_data(request(s, Request::ListDisplays)) {
        Some(ResultData::Displays { displays, video }) => (displays, video),
        other => panic!("{other:?}"),
    }
}

/// What stage `n` shows: the barcode's frame number, and the colours at the centres of the
/// test card's four quadrants.
fn probe(s: &mut OfflineShow, n: u128) -> (Option<u16>, Vec<[u8; 4]>) {
    let points = vec![[0.25, 0.3], [0.75, 0.3], [0.25, 0.8], [0.75, 0.8]];
    match ok_data(request(
        s,
        Request::StageProbe {
            stage: stage_id(n),
            points,
        },
    )) {
        Some(ResultData::StageProbe { frame, colours }) => (frame, colours),
        other => panic!("{other:?}"),
    }
}

const BLACK: [u8; 4] = [0, 0, 0, 255];
const QUADRANTS: [[u8; 4]; 4] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 0, 255],
];

/// Where stage `n`'s route is.
fn state(s: &mut OfflineShow, n: u128) -> Option<RouteState> {
    mappings(s)
        .into_iter()
        .find(|e| e.route == route_id(n))
        .and_then(|e| e.state)
}

fn logged(s: &mut OfflineShow, text: &str) -> bool {
    s.take_outbound().iter().any(|m| match m {
        ServerMessage::Log { message, .. } => message.contains(text),
        ServerMessage::LogEntry { entry, .. } => entry.message.contains(text),
        _ => false,
    })
}

/// VID-01, VID-12: a workspace whose stage is shown on a chosen display opens with the stage
/// up on that display and black (nothing plays); the test card drawn on it reads back as its
/// frame number and its four colours.
#[test]
fn a_stage_on_its_chosen_display_shows_black_and_then_the_test_card() {
    let mut s = stage_show(
        with_stages(vec![], vec![stage(1)]),
        virtual_host(),
        Some("V1"),
    );
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
    assert_eq!(probe(&mut s, 1), (None, vec![BLACK; 4]));
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::StageTestCard {
            stage: stage_id(1),
            frame: 4321,
        },
    });
    assert!(matches!(
        &replies[..],
        [ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }]
    ));
    assert_eq!(probe(&mut s, 1), (Some(4321), QUADRANTS.to_vec()));
    assert_eq!(s.stalls(), 0);
}

/// A new workspace on a Mac with two displays has one stage, "Stage 1", on the main display
/// (the first listed) and a route for each display (#887): with its pixel size, shown on it on
/// this machine, keeping black, and
/// hidden until a picture plays on it (#708), so no display is covered before then.
#[test]
fn a_new_workspace_has_one_stage_on_the_main_display_and_a_route_for_each_display() {
    let mut c: ControlConfig = config(&workspace(vec![]));
    c.stage_host = Some(virtual_host());
    let mut s = OfflineShow::empty(mixer_config(), c).unwrap();
    s.set_settle_timeout(SETTLE);
    assert!(s.wait_for(|c| c.displays().len() == 2));
    s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    s.settle_stages();
    let ws = s.control().workspace().clone();
    assert_eq!(
        ws.stages
            .iter()
            .map(|st| (st.name.as_str(), st.width, st.height, st.keep_black))
            .collect::<Vec<_>>(),
        [("Stage 1", 1920, 1080, true)]
    );
    let entries = mappings(&mut s);
    assert_eq!(
        entries
            .iter()
            .map(|e| e.mapping.as_ref().map(|m| m.display.as_str()))
            .collect::<Vec<_>>(),
        [Some("V1"), Some("V2")]
    );
    assert!(entries.iter().all(|e| e.state == Some(RouteState::Hidden)));
    let (_, stages) = route_displays(&mut s);
    assert!(stages.iter().all(|e| e.panicked), "their black is down");
    assert_eq!(s.stalls(), 0);
}

/// The displays the stage host lists are the operator's choices; choosing one shows the stage
/// there and is kept per machine; an unknown display or stage is refused and changes nothing.
#[test]
fn a_stage_display_is_chosen_from_the_listed_displays() {
    let mut s = stage_show(with_stages(vec![], vec![stage(1)]), virtual_host(), None);
    let (list, video) = displays(&mut s);
    assert_eq!(video, Some(true));
    assert_eq!(
        list.iter()
            .map(|d| (d.id.as_str(), d.width, d.height))
            .collect::<Vec<_>>(),
        [("V1", 1920, 1080), ("V2", 1280, 720)]
    );
    let set = |s: &mut OfflineShow, route: RouteId, display: Option<&str>| {
        request(
            s,
            Request::SetRouteDisplay {
                route,
                display: display.map(Into::into),
                partial: None,
            },
        )
    };
    match set(&mut s, route_id(1), Some("nope")) {
        Outcome::Error(e) => assert_eq!(e.code, ErrorCode::NotFound),
        o => panic!("{o:?}"),
    }
    match set(&mut s, route_id(9), Some("V2")) {
        Outcome::Error(e) => assert_eq!(e.code, ErrorCode::NotFound),
        o => panic!("{o:?}"),
    }
    assert_eq!(state(&mut s, 1), Some(RouteState::NoDisplay));
    assert!(matches!(
        set(&mut s, route_id(1), Some("V2")),
        Outcome::Ok(_)
    ));
    s.settle_stages();
    let entry = mappings(&mut s).remove(0);
    assert_eq!(
        entry.mapping,
        Some(DisplayChoice {
            display: "V2".into(),
            name: "Virtual V2".into(),
            width: 1280,
            height: 720,
            partial: None,
        })
    );
    assert_eq!(
        entry.state,
        Some(RouteState::Shown {
            display: "V2".into()
        })
    );
    // Cleared: no display again.
    assert!(matches!(set(&mut s, route_id(1), None), Outcome::Ok(_)));
    s.settle_stages();
    assert_eq!(state(&mut s, 1), Some(RouteState::NoDisplay));
}

/// `store_route_display` keeps a display choice made on another machine whether or not this one
/// lists it: the route is shown on nothing, naming that display, and never on another one; a
/// listed display is shown on as usual; a choice that is not one is refused and changes nothing.
#[test]
fn a_display_choice_from_another_machine_is_kept_and_its_route_shows_it_missing() {
    let mut s = stage_show(
        with_stages(vec![], vec![stage(1)]),
        virtual_host(),
        Some("V1"),
    );
    let store = |s: &mut OfflineShow, choice: DisplayChoice| {
        request(
            s,
            Request::StoreRouteDisplay {
                route: route_id(1),
                choice,
            },
        )
    };
    let far = DisplayChoice {
        display: "ghost-display".into(),
        name: "Projector 3".into(),
        width: 1920,
        height: 1080,
        partial: None,
    };
    assert!(matches!(store(&mut s, far.clone()), Outcome::Ok(_)));
    s.settle_stages();
    let entry = mappings(&mut s).remove(0);
    assert_eq!(entry.mapping, Some(far.clone()), "kept as chosen");
    assert_eq!(
        entry.state,
        Some(RouteState::DisplayMissing {
            display: "ghost-display".into()
        }),
        "unavailable, never moved to V1 or V2"
    );
    // A display this machine lists works as set_route_display would.
    assert!(matches!(store(&mut s, mapping("V2")), Outcome::Ok(_)));
    s.settle_stages();
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V2".into()
        })
    );
    // Refusals change nothing: bad text, a size out of range, a part that is not one, no route.
    let mut bad = far.clone();
    bad.name = "line\nbreak".into();
    let mut wide = far.clone();
    wide.width = 0;
    let mut part = far.clone();
    part.partial = Some(openlab_core::Partial {
        columns: 1,
        rows: 1,
        index: 0,
    });
    for choice in [bad, wide, part] {
        match store(&mut s, choice) {
            Outcome::Error(e) => assert_eq!(e.code, ErrorCode::BadRequest),
            o => panic!("{o:?}"),
        }
    }
    match request(
        &mut s,
        Request::StoreRouteDisplay {
            route: route_id(9),
            choice: far,
        },
    ) {
        Outcome::Error(e) => assert_eq!(e.code, ErrorCode::NotFound),
        o => panic!("{o:?}"),
    }
    assert_eq!(mappings(&mut s).remove(0).mapping, Some(mapping("V2")));
}

/// A stage with no display on this machine, or whose display is not connected, is not an
/// error: the workspace opens, the stage says why it is not shown, and the log warns.
#[test]
fn a_stage_without_its_display_opens_with_a_warning() {
    let ws = with_stages(vec![], vec![stage(1), stage(2)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(virtual_host());
    c.machine
        .set_route_display(ws.id, route_id(2), Some(mapping("GONE")))
        .unwrap();
    c.push_log = true;
    let mut s = show_patient(ws, c);
    s.settle_stages();
    assert_eq!(state(&mut s, 1), Some(RouteState::NoDisplay));
    assert_eq!(
        state(&mut s, 2),
        Some(RouteState::DisplayMissing {
            display: "GONE".into()
        })
    );
    assert!(logged(&mut s, "has no display on this computer"));
}

/// Keep-black off (p. 227): with nothing playing the stage's window is hidden.
#[test]
fn a_stage_with_keep_black_off_is_hidden_while_nothing_plays() {
    let mut st = stage(1);
    st.keep_black = false;
    let mut s = stage_show(with_stages(vec![], vec![st]), virtual_host(), Some("V1"));
    assert_eq!(state(&mut s, 1), Some(RouteState::Hidden));
}

/// A tone long enough to outlast every wait below.
fn tone_cue() -> openlab_core::Cue {
    let samples = show::media::tone(RATE as usize * 600, RATE);
    audio(1, &wav(&samples), 0)
}

/// Every block rendered from frame `from` on carries the tone: no gap in the sound.
fn frames_are_sound(s: &OfflineShow, from: usize) -> bool {
    let left = s.channel(0);
    let tail = left.get(from..).unwrap_or_default();
    !tail.is_empty()
        && tail
            .chunks(BLOCK as usize)
            .all(|block| block.iter().any(|x| x.abs() > 0.01))
}

/// A crashed stage host (killed) never stops sound: the cue plays on through the crash, the
/// engine starts a new stage host, and the stage is back on its display, black.
#[test]
fn a_killed_stage_host_is_replaced_and_the_sound_plays_on() {
    let mut s = stage_show(
        with_stages(vec![tone_cue()], vec![stage(1)]),
        virtual_host(),
        Some("V1"),
    );
    s.transport(TransportAction::Go { list: list_id() });
    s.run(BLOCK * 20);
    let first = s.control().stage_host_pid().expect("a running stage host");
    let killed = std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let before = s.channel(0).len();
    // Sound goes on while the engine notices and replaces the stage host.
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
    s.run(BLOCK * 20);
    assert!(frames_are_sound(&s, before), "the cue stopped");
    s.settle_stages();
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
    assert_eq!(probe(&mut s, 1), (None, vec![BLACK; 4]));
    assert_eq!(s.stalls(), 0);
}

fn virtual_display(id: &str, width: u32, height: u32) -> Display {
    Display {
        id: id.into(),
        name: format!("Virtual {id}"),
        width,
        height,
        fps: 60,
        main: false,
    }
}

/// A stage's display unplugged while a cue plays: no crash, the stage carries a warning, the
/// cue plays on (its sound is heard), and the stage is back on the display when it returns.
#[test]
fn a_stage_display_unplugged_mid_cue_warns_and_comes_back() {
    let ws = with_stages(vec![tone_cue()], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(virtual_host());
    c.push_log = true;
    c.machine
        .set_route_display(ws.id, route_id(1), Some(mapping("V1")))
        .unwrap();
    let mut s = show_patient(ws, c);
    s.settle_stages();
    s.transport(TransportAction::Go { list: list_id() });
    s.run(BLOCK * 4);
    let playing = s.channel(0).len();
    s.control_mut()
        .set_virtual_displays(vec![virtual_display("V2", 1280, 720)]);
    let missing = RouteState::DisplayMissing {
        display: "V1".into(),
    };
    assert!(s.wait_for(|c| c.route_state(route_id(1)) == Some(&missing)));
    s.run(BLOCK * 8);
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::DisplayMissing {
            display: "V1".into()
        })
    );
    assert!(logged(&mut s, "its display Virtual V1 is not connected"));
    s.control_mut().set_virtual_displays(vec![
        virtual_display("V1", 1920, 1080),
        virtual_display("V2", 1280, 720),
    ]);
    let shown = RouteState::Shown {
        display: "V1".into(),
    };
    assert!(s.wait_for(|c| c.route_state(route_id(1)) == Some(&shown)));
    s.run(BLOCK * 8);
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
    assert_eq!(probe(&mut s, 1), (None, vec![BLACK; 4]));
    assert!(frames_are_sound(&s, playing), "the cue stopped");
    assert_eq!(s.stalls(), 0);
}

/// A stage host that stops answering pings is killed after `answer_within` and replaced. Only
/// the ping deadline is short: a replacement slow to start (a loaded machine) is not killed.
#[test]
fn a_hung_stage_host_is_killed_and_replaced() {
    let hand = HandClock::new();
    let mut host = virtual_host();
    hand.drive(&mut host);
    host.answer_within = Duration::from_secs(5);
    let mut s = stage_show(with_stages(vec![], vec![stage(1)]), host, Some("V1"));
    let first = hand.hang_until_killed(&mut s, 5);
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
    assert!(!alive(first), "the hung stage host was not killed");
    s.settle_stages();
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
}

/// #789 flow: control thread hung (no alive mark) with a stage host running: the supervisor
/// sleeps between its checks, still kills and relaunches a stage host that stops answering, and
/// pings again as soon as the control thread is alive. The control thread hangs while the test
/// does not tick it; the supervisor's clock moves by hand past many pings. Its wakes are counted:
/// a supervisor whose next ping (never sent) were its deadline would wake without end in the
/// bounded waits for its reports.
#[test]
fn control_thread_hung_the_supervisor_sleeps_still_replaces_a_hung_stage_host_and_pings_when_alive()
{
    let hand = HandClock::new();
    let mut host = virtual_host();
    hand.drive(&mut host);
    host.answer_within = Duration::from_secs(5);
    let mut s = stage_show(with_stages(vec![], vec![stage(1)]), host, Some("V1"));
    let first = s.control().stage_host_pid().expect("a stage host runs");
    let woke = hand.wakes();
    for _ in 0..6 {
        hand.advance(&mut s, 1);
        while s.handle_next_within(Duration::from_millis(200)) {}
    }
    let wakes = hand.wakes() - woke;
    // Six moves of the clock, an answered ping, a few reports: tens at most, never thousands.
    assert!(wakes < 200, "the supervisor woke {wakes} times while idle");
    // The stage host stops answering while the control thread is still hung: no ping goes, so
    // nothing tells it is hung yet.
    s.control_mut().hang_stage_host();
    let sent = hand.pings();
    hand.advance(&mut s, 10);
    while s.handle_next_within(Duration::from_millis(200)) {}
    assert_eq!(
        hand.pings(),
        sent,
        "a ping went while the control thread was hung"
    );
    // The control thread runs again: a ping goes at once, without the clock moving.
    assert!(
        s.wait_for(|_| hand.pings() > sent),
        "no ping when alive again"
    );
    hand.advance(&mut s, 6);
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
    assert!(!alive(first), "the hung stage host was not killed");
    s.settle_stages();
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
}

/// Stage 1 on V1 (standing for the display with the menu bar) and stage 2 on V2, both keeping
/// black, on a stage host with `extra` arguments and a hand-moved supervisor clock.
fn menu_bar_show(hand: &HandClock, extra: &[&str]) -> OfflineShow {
    menu_bar_show_gated(hand, extra, None)
}

/// [`menu_bar_show`] whose engine writes to the stage host through `gate`.
fn menu_bar_show_gated(hand: &HandClock, extra: &[&str], gate: Option<&WriterGate>) -> OfflineShow {
    let args: Vec<&str> = ["--virtual-displays", "V1:1920x1080,V2:1280x720"]
        .into_iter()
        .chain(["--menu-bar-display", "V1"])
        .chain(extra.iter().copied())
        .collect();
    let mut host = host_config(&args);
    host.hello_within = SLOW_MACHINE;
    hand.drive(&mut host);
    host.writer_gate = gate.cloned();
    let ws = with_stages(vec![], vec![stage(1), stage(2)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    for (n, display) in [(1, "V1"), (2, "V2")] {
        c.machine
            .set_route_display(ws.id, route_id(n), Some(mapping(display)))
            .unwrap();
    }
    c.push_log = true;
    let mut s = show_patient(ws, c);
    s.settle_stages();
    s
}

/// #708 flow: a hung engine while a stage covers the only display: the stage stands back by
/// itself and the operator reaches the app. The engine's control thread stops (the test stops
/// calling into it) while its supervisor's clock runs on: no ping goes (each needs the control
/// thread to have said it runs), so after the stage host's silence limit (2 s here; shipped
/// `ENGINE_SILENCE`, 4 s) the window on the display with the menu bar (V1) stands back, and
/// says so, while both stages stay as they were. Waits are on the stage host's report, bounded.
#[test]
fn a_hung_engine_while_a_stage_covers_the_only_display_the_stage_stands_back_by_itself() {
    let hand = HandClock::new();
    let mut s = menu_bar_show(&hand, &["--engine-silence-ms", "2000"]);
    let shown = |d: &str| Some(RouteState::Shown { display: d.into() });
    assert_eq!(state(&mut s, 1), shown("V1"));
    assert_eq!(state(&mut s, 2), shown("V2"));
    s.take_outbound();
    // The control thread hangs. Its supervisor's clock moves a second at a time: a ping would
    // go each time if pings did not wait for the control thread.
    let mut stood_back = false;
    for _ in 0..80 {
        hand.advance(&mut s, 1);
        while s.handle_next_within(Duration::from_millis(100)) {}
        if logged(&mut s, "stands back under the app's windows") {
            stood_back = true;
            break;
        }
    }
    assert!(
        stood_back,
        "the stage on the menu bar's display never stood back"
    );
    assert_eq!(
        s.control().route_state(route_id(1)),
        shown("V1").as_ref(),
        "still drawn"
    );
    assert_eq!(s.control().route_state(route_id(2)), shown("V2").as_ref());
}

/// #708: the app's `set_stand_back` reaches the stage host (the window on the display with the
/// menu bar stands back, and covers again when it is turned off), and a stage host started while
/// it is on (after a crash) is told again.
#[test]
fn set_stand_back_reaches_the_stage_host_and_a_relaunched_one() {
    let hand = HandClock::new();
    let mut s = menu_bar_show(&hand, &[]);
    s.take_outbound();
    assert!(matches!(
        request(&mut s, Request::SetStandBack { on: true }),
        Outcome::Ok(_)
    ));
    let said = |s: &mut OfflineShow, text: &str| {
        let mut seen = false;
        for _ in 0..50 {
            s.tick();
            if logged(s, text) {
                seen = true;
                break;
            }
            let _ = s.handle_next_within(Duration::from_millis(100));
        }
        seen
    };
    assert!(said(&mut s, "stands back for the app's question"));
    let first = s.control().stage_host_pid().expect("a stage host runs");
    let killed = std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
    s.settle_stages();
    assert!(
        said(&mut s, "stands back for the app's question"),
        "told again"
    );
    // #795 S7: answered only once the stage host has covered again (it says so in the show log
    // first): the app raises its own black on that display only then, so the black is never
    // over the picture for a frame. Nothing else is unsettled here, so the stages settle the
    // moment the answer goes.
    let covered_when_answered = std::cell::Cell::new(None);
    let id = s.request_id();
    let replies = s.send_until(
        ClientMessage::Request {
            id,
            request: Request::SetStandBack { on: false },
        },
        |c| {
            let settled = c.stages_settled();
            if settled && covered_when_answered.get().is_none() {
                covered_when_answered.set(Some(log_says(c, "covers its display again")));
            }
            settled
        },
    );
    assert!(answered(&replies, id), "{replies:?}");
    assert_eq!(
        covered_when_answered.get(),
        Some(true),
        "answered only after the stage host covered again"
    );
}

/// Whether the show log has a line containing `text`.
fn log_says(c: &openlab_engine::control::Control, text: &str) -> bool {
    c.show_log()
        .tail(2000)
        .into_iter()
        .any(|e| e.message.contains(text))
}

/// Whether `replies` hold an `ok` answer to request `id`.
fn answered(replies: &[ServerMessage], id: openlab_core::protocol::RequestId) -> bool {
    replies.iter().any(
        |m| matches!(m, ServerMessage::Result { id: got, outcome: Outcome::Ok(_) } if *got == id),
    )
}

/// #795 S7: `set_stand_back` waits for the stage host to have done it even when nothing changes
/// (the app's engine watch asks that every second: after a hung engine recovers, its answer must
/// not come before the stage host, standing back for that silence, covers again); one whose
/// stage host hung before doing it is answered when that stage host stops, never left waiting
/// (or half a second after it was asked, whichever is first: the next test); with no stage host
/// it is answered at once.
#[test]
fn set_stand_back_waits_for_the_stage_host_when_nothing_changes_and_is_answered_when_it_is_killed()
{
    let hand = HandClock::new();
    let mut s = menu_bar_show(&hand, &[]);
    assert!(matches!(
        request(&mut s, Request::SetStandBack { on: true }),
        Outcome::Ok(_)
    ));
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::SetStandBack { on: true },
    });
    assert!(
        !answered(&replies, id),
        "the same again: waits for the stage host too"
    );
    assert_eq!(s.control().stand_back_answers_held(), 1);
    assert!(
        s.wait_for(|c| c.stand_back_answers_held() == 0),
        "answered once the stage host did it"
    );
    let first = s.control().stage_host_pid().expect("a stage host runs");
    let queued = s.control_mut().hang_stage_host();
    assert!(s.wait_for(|_| queued.load(std::sync::atomic::Ordering::SeqCst)));
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::SetStandBack { on: false },
    });
    assert!(!answered(&replies, id), "waits for the stage host");
    assert_eq!(s.control().stand_back_answers_held(), 1);
    // A client flipping it again and again meanwhile: answers held are bounded, the oldest
    // answered early.
    for n in 0..100 {
        let id = s.request_id();
        s.send(ClientMessage::Request {
            id,
            request: Request::SetStandBack { on: n % 2 == 0 },
        });
    }
    assert_eq!(s.control().stand_back_answers_held(), 64);
    // Killed from outside before the answers' half-second limit (the supervisor's clock does
    // not move): the answers go as it stops.
    let killed = std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(
        s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first) && c.stages_settled()),
        "answered once the hung stage host was replaced"
    );
    assert_eq!(s.control().stand_back_answers_held(), 0);
    assert!(
        !log_says(s.control(), "answered without it"),
        "answered by the stop, not by the limit"
    );

    // No stage host to wait for: answered at once.
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut bare = show_patient(ws.clone(), config(&ws));
    let id = bare.request_id();
    let replies = bare.send(ClientMessage::Request {
        id,
        request: Request::SetStandBack { on: true },
    });
    assert!(answered(&replies, id), "{replies:?}");
}

/// Pauses the engine's writer to the stage host through `gate` once it holds a line, so it
/// takes no more from its queue: what a test sends next waits in the queue, then the backlog,
/// however late the writer thread is scheduled.
fn hold_writer(s: &mut OfflineShow, gate: &WriterGate) {
    gate.pause();
    s.control().send_stage_picture(ToStage::TestCard {
        stage: stage_id(1),
        frame: u16::MAX,
    });
    assert!(
        s.wait_for(|_| gate.holding() == 1),
        "the writer holds a line"
    );
}

/// Whether the writer (`gate`) has written the `TestCard` of frame `frame`.
fn writes_card(gate: &WriterGate, frame: u16) -> bool {
    (gate.written().iter()).any(|l| {
        matches!(decode_to_stage(l.as_bytes()), Ok(ToStage::TestCard { frame: f, .. }) if f == frame)
    })
}

/// Lines a held writer wrote (`gate`), decoded, from the first `TestCard` of frame `from` on.
fn written_from(gate: &WriterGate, from: u16) -> Vec<ToStage> {
    let mut all: Vec<ToStage> = (gate.written().iter())
        .map(|l| decode_to_stage(l.as_bytes()).unwrap())
        .collect();
    let start = (all.iter())
        .position(|m| matches!(m, ToStage::TestCard { frame, .. } if *frame == from))
        .expect("the burst was written");
    all.split_off(start)
}

/// #795 S7 (High found by the flaky stand-back test): the engine's writer thread to the stage
/// host is held (a busy machine that does not schedule it) while a client flips `set_stand_back`
/// 120 times and 120 picture messages go: the stage host, reading as it should, is not stopped as
/// not reading. Once the writer runs again everything reaches it in order, the stand-backs
/// waiting merged into the newest (its answer covers every older one): every held answer goes on
/// the stage host's word, and the stage shows the last picture.
#[test]
fn a_burst_while_the_engine_writer_is_held_reaches_a_healthy_stage_host_in_order() {
    let hand = HandClock::new();
    let gate = WriterGate::default();
    let mut s = menu_bar_show_gated(&hand, &[], Some(&gate));
    let pid = s.control().stage_host_pid().expect("a stage host runs");
    s.take_outbound();
    hold_writer(&mut s, &gate);
    const BURST: u16 = 120;
    for n in 0..BURST {
        let id = s.request_id();
        s.send(ClientMessage::Request {
            id,
            request: Request::SetStandBack { on: n % 2 == 0 },
        });
        s.control().send_stage_picture(ToStage::TestCard {
            stage: stage_id(1),
            frame: n,
        });
    }
    // Every order has reached the supervisor once this is queued behind them.
    let queued = s.control().send_stage_host_queued(ToStage::TestCard {
        stage: stage_id(1),
        frame: BURST,
    });
    assert!(s.wait_for(|_| queued.load(std::sync::atomic::Ordering::SeqCst)));
    assert_eq!(s.control().stage_host_pid(), Some(pid));
    assert_eq!(s.control().stand_back_answers_held(), 64);
    gate.resume();
    assert!(
        s.wait_for(|c| c.stand_back_answers_held() == 0 && c.stages_settled()),
        "the held answers went on the stage host's word"
    );
    // The newest stand-back goes before the last two pictures, so its answer may be in before the
    // writer thread has written those.
    assert!(
        s.wait_for(|_| writes_card(&gate, BURST)),
        "the last picture was written"
    );
    assert_eq!(s.control().stage_host_pid(), Some(pid), "not stopped");
    assert!(!log_says(s.control(), "video output stopped"));
    assert!(!log_says(s.control(), "answered without it"));
    let written = written_from(&gate, 0);
    let frames: Vec<u16> = (written.iter())
        .filter_map(|m| match m {
            ToStage::TestCard { frame, .. } => Some(*frame),
            _ => None,
        })
        .collect();
    assert_eq!(
        frames,
        (0..=BURST).collect::<Vec<_>>(),
        "every picture, in order"
    );
    let stand_backs: Vec<(usize, bool, u64)> = (written.iter().enumerate())
        .filter_map(|(i, m)| match m {
            ToStage::StandBack { on, seq } => Some((i, *on, *seq)),
            _ => None,
        })
        .collect();
    assert!(
        stand_backs.windows(2).all(|w| w[0].2 < w[1].2),
        "stand-backs in order: {stand_backs:?}"
    );
    assert!(
        stand_backs.len() < usize::from(BURST),
        "those waiting were merged"
    );
    // The newest (the last flip, off) comes where it was sent: after the second-last picture.
    let &(at, on, _) = stand_backs.last().unwrap();
    assert!(!on);
    assert!(matches!(
        written.get(at - 1),
        Some(ToStage::TestCard { frame, .. }) if *frame == BURST - 2
    ));
    assert_eq!(probe(&mut s, 1).0, Some(BURST));
}

/// The engine's writer to the stage host taking nothing for the stage host's answer time (on
/// the supervisor's clock) gets it stopped as not reading, and replaced; less is waited out.
#[test]
fn a_stage_host_whose_input_takes_nothing_past_the_answer_time_is_stopped_and_replaced() {
    let hand = HandClock::new();
    let gate = WriterGate::default();
    let mut host = virtual_host();
    hand.drive(&mut host);
    host.answer_within = Duration::from_secs(5);
    host.writer_gate = Some(gate.clone());
    let mut s = stage_show(with_stages(vec![], vec![stage(1)]), host, Some("V1"));
    let first = s.control().stage_host_pid().expect("a stage host runs");
    s.take_outbound();
    hold_writer(&mut s, &gate);
    for frame in 0..100 {
        s.control().send_stage_picture(ToStage::TestCard {
            stage: stage_id(1),
            frame,
        });
    }
    let queued = s.control().send_stage_host_queued(ToStage::TestCard {
        stage: stage_id(1),
        frame: 100,
    });
    assert!(s.wait_for(|_| queued.load(std::sync::atomic::Ordering::SeqCst)));
    hand.advance(&mut s, 4);
    while s.handle_next_within(Duration::from_millis(100)) {}
    assert_eq!(s.control().stage_host_pid(), Some(first), "stopped early");
    hand.advance(&mut s, 2);
    assert!(s.wait_for(|c| c.stage_host_pid() != Some(first)));
    assert!(log_says(
        s.control(),
        "video output stopped: it stopped reading its input; restarting it"
    ));
    gate.resume();
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
    assert!(!alive(first), "the stage host not reading was not killed");
    s.settle_stages();
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
}

/// More than the backlog's bound waiting for the stage host gets it stopped at once, whatever
/// the clock says: what waits for it is bounded.
#[test]
fn a_stage_host_more_than_the_backlog_behind_is_stopped_at_once() {
    let hand = HandClock::new();
    let gate = WriterGate::default();
    let mut host = virtual_host();
    hand.drive(&mut host);
    host.writer_gate = Some(gate.clone());
    let mut s = stage_show(with_stages(vec![], vec![stage(1)]), host, Some("V1"));
    let first = s.control().stage_host_pid().expect("a stage host runs");
    s.take_outbound();
    hold_writer(&mut s, &gate);
    // The writer's queue (64), then one past the bound.
    for n in 0..BACKLOG_LINES + 64 + 1 {
        s.control().send_stage_picture(ToStage::TestCard {
            stage: stage_id(1),
            frame: u16::try_from(n % 1000).unwrap(),
        });
    }
    assert!(s.wait_for(|c| c.stage_host_pid() != Some(first)));
    assert!(log_says(s.control(), "messages waiting for it"));
    gate.resume();
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
    s.settle_stages();
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
}

/// #795 S7 (M1): a stage host hung with no question up holds the app's engine-watch ask, which
/// must still be answered within half a second (the watch asks every second and takes an ask
/// unanswered by the next as a silent engine, standing its black back under the frozen window).
/// Not before: a stage host that answers does so in milliseconds, so the answer still follows it.
#[test]
fn set_stand_back_held_by_a_hung_stage_host_is_answered_after_half_a_second() {
    let hand = HandClock::new();
    let mut s = menu_bar_show(&hand, &[]);
    let queued = s.control_mut().hang_stage_host();
    assert!(s.wait_for(|_| queued.load(std::sync::atomic::Ordering::SeqCst)));
    let pid = s.control().stage_host_pid().expect("a stage host runs");
    // The watch's ask: nothing changes.
    let id = s.request_id();
    let ticks = std::cell::Cell::new(0u32);
    let held_within = std::cell::Cell::new(true);
    let replies = s.send_until(
        ClientMessage::Request {
            id,
            request: Request::SetStandBack { on: false },
        },
        |c| {
            let n = ticks.get();
            ticks.set(n + 1);
            match n {
                0 => hand.nudge_ms(c, 400),
                // Within half a second, ticked many times: still waiting for the stage host.
                1..50 => held_within.set(held_within.get() && c.stand_back_answers_held() == 1),
                50 => hand.nudge_ms(c, 200),
                _ => {}
            }
            n > 50 && c.stand_back_answers_held() == 0
        },
    );
    assert!(held_within.get(), "answered before half a second passed");
    assert!(
        answered(&replies, id),
        "not answered once half a second passed ({} held): {replies:?}",
        s.control().stand_back_answers_held()
    );
    assert_eq!(
        s.control().stage_host_pid(),
        Some(pid),
        "answered without the hung stage host being killed"
    );
    assert!(
        log_says(s.control(), "answered without it"),
        "the late answer is logged"
    );
}

/// A stage host slow to start (here a second of real time before it runs, while the
/// supervisor's clock is moved past a ping's answer time) is not killed as hung: `hello` has a
/// deadline of its own.
#[test]
fn a_stage_host_slow_to_start_is_not_killed_as_hung() {
    let script = format!("sleep 1; exec '{STAGE_HOST}' --virtual-displays V1:64x36");
    let hand = HandClock::new();
    let mut host = host_config(&["-c", &script]);
    host.program = PathBuf::from("/bin/sh");
    // A ping's answer time the 6 s below goes past, so only hello's own limit spares it.
    host.answer_within = Duration::from_secs(5);
    host.max_restarts = 1;
    host.retry_after = Duration::from_secs(3600);
    hand.drive(&mut host);
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    c.push_log = true;
    let mut s = show_patient(ws, c);
    // Before its hello (the script is still asleep): past a ping's answer time, short of
    // hello's.
    hand.advance(&mut s, 6);
    assert!(s.wait_for(|c| !c.displays().is_empty()), "no hello");
    assert!(s.control().stage_host_pid().is_some());
    assert!(!logged(&mut s, "video output stopped"), "it was killed");
}

/// The stage host ends with the engine: on shutdown it is asked to quit, and if the engine
/// vanished its input would close, which ends it too. It is never left running.
#[test]
fn the_stage_host_does_not_outlive_the_engine() {
    let mut s = stage_show(
        with_stages(vec![], vec![stage(1)]),
        virtual_host(),
        Some("V1"),
    );
    let pid = s.control().stage_host_pid().unwrap();
    s.shutdown();
    drop(s);
    assert!(gone_within(pid, 5_000), "stage host {pid} still running");
}

/// A stage host that floods the engine with garbage (here a shell printing forever) is killed
/// as broken, and after too many starts video output pauses; sound is never touched.
#[test]
fn a_stage_host_sending_garbage_is_stopped_and_sound_plays_on() {
    let mut host = host_config(&["-c", "yes 'not a message'"]);
    host.program = PathBuf::from("/bin/sh");
    host.max_restarts = 2;
    host.retry_after = Duration::from_secs(3600);
    let ws = with_stages(vec![tone_cue()], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    let mut s = show_patient(ws, c);
    s.transport(TransportAction::Go { list: list_id() });
    s.run(BLOCK * 4);
    let started = s.channel(0).len();
    let mut stopped = 0;
    let mut paused = false;
    // Each start is killed for flooding; the third report says video output is off.
    for _ in 0..200 {
        s.run(BLOCK * 4);
        for m in s.take_outbound() {
            if let ServerMessage::Log { message, .. } = m
                && message.contains("video output stopped")
            {
                stopped += 1;
                paused |= message.contains("stages are not shown");
            }
        }
        if paused {
            break;
        }
        s.wait_step();
    }
    assert!(paused, "video output never paused ({stopped} stops)");
    assert!(frames_are_sound(&s, started), "the cue stopped");
    assert!(s.control().stage_host_pid().is_none());
}

/// A stage host that sends a burst of `log` messages has only a few a second put in the show
/// log, so it cannot flood the log or the clients.
#[test]
fn a_stage_host_logging_in_a_burst_is_rate_limited() {
    let script = r#"printf '{"type":"hello","version":LINK,"pid":1,"video":true}\n'; i=0; while [ $i -lt 500 ]; do printf '{"type":"log","level":"warn","message":"burst"}\n'; i=$((i+1)); done; cat > /dev/null"#.replace("LINK", &LINK_VERSION.to_string());
    let mut host = host_config(&["-c", &script]);
    host.program = PathBuf::from("/bin/sh");
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    let mut s = show_patient(ws, c);
    assert!(s.wait_for(|c| c.stage_host_pid().is_some()));
    let mut seen = 0;
    for _ in 0..200 {
        s.tick();
        seen += s
            .take_outbound()
            .iter()
            .filter(|m| matches!(m, ServerMessage::Log { message, .. } if message == "stage host: burst"))
            .count();
        s.wait_step();
    }
    assert!((1..=40).contains(&seen), "{seen} burst lines logged");
}

fn command(s: &mut OfflineShow, command: openlab_core::Command) -> Outcome {
    let id = s.request_id();
    s.send(ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    })
    .into_iter()
    .find_map(|m| match m {
        ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
        _ => None,
    })
    .unwrap_or_else(|| panic!("no answer to command {id:?}"))
}

fn undo(s: &mut OfflineShow) {
    let id = s.request_id();
    assert!(
        s.send(ClientMessage::Undo { id }).iter().any(|m| matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )),
        "undo refused"
    );
}

fn stage_names(s: &OfflineShow) -> Vec<String> {
    s.control()
        .workspace()
        .stages
        .iter()
        .map(|st| st.name.clone())
        .collect()
}

/// What display `display` shows: the test card frame on top, if any.
fn display_frame(s: &mut OfflineShow, display: &str) -> Option<u16> {
    let id = s.request_id();
    let replies = s.send_until(
        ClientMessage::Request {
            id,
            request: Request::DisplayProbe {
                display: display.into(),
                points: vec![[0.5, 0.5]],
            },
        },
        |c| c.stages_settled(),
    );
    match replies.into_iter().find_map(|m| match m {
        ServerMessage::Result { id: got, outcome } if got == id => Some(outcome),
        _ => None,
    }) {
        Some(Outcome::Ok(body)) => match body.data {
            Some(ResultData::StageProbe { frame, .. }) => frame,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

fn test_card(s: &mut OfflineShow, n: u128, frame: u16) {
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::StageTestCard {
            stage: stage_id(n),
            frame,
        },
    });
    assert!(matches!(
        &replies[..],
        [ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }]
    ));
}

/// Opens or closes stage `n`'s monitor window, as the app's monitor buttons do.
fn set_monitor(s: &mut OfflineShow, n: u128, open: bool) -> Outcome {
    request(
        s,
        Request::SetStageMonitor {
            stage: stage_id(n),
            open,
        },
    )
}

/// What stage `n`'s monitor window shows at a content size of `size` pixels: the test card's
/// frame and the colours at `points`; no colours when it has no monitor window open.
fn monitor_shows(
    s: &mut OfflineShow,
    n: u128,
    (width, height): (u32, u32),
    points: &[[f32; 2]],
) -> (Option<u16>, Vec<[u8; 4]>) {
    match ok_data(request(
        s,
        Request::MonitorProbe {
            stage: stage_id(n),
            width,
            height,
            points: points.to_vec(),
        },
    )) {
        Some(ResultData::StageProbe { frame, colours }) => (frame, colours),
        other => panic!("{other:?}"),
    }
}

fn monitor_listed(s: &mut OfflineShow, n: u128) -> bool {
    route_displays(s)
        .1
        .into_iter()
        .find(|e| e.stage == stage_id(n))
        .is_some_and(|e| e.monitor)
}

/// The test card's quadrant centres (as [`probe`] reads them) on a stage fitted inside
/// `[left, top, right, bottom]` of a window.
fn quadrants_in([left, top, right, bottom]: [f32; 4]) -> Vec<[f32; 2]> {
    [[0.25, 0.3], [0.75, 0.3], [0.25, 0.8], [0.75, 0.8]]
        .iter()
        .map(|[x, y]| [left + x * (right - left), top + y * (bottom - top)])
        .collect()
}

/// #648 flow: the monitor button beside a stage in settings, or on a Video cue's I/O tab → a
/// resizable window shows that stage scaled to fit, with black bars where shapes differ. Both
/// buttons send `set_stage_monitor`; the stage host draws the window. Read back at a window of
/// the stage's shape, a square one (bars above and below) and, for a tall stage with no
/// display, a wide one (bars at the sides).
#[test]
fn the_monitor_button_opens_a_window_showing_the_stage_scaled_to_fit_with_black_bars() {
    let mut tall = stage_sized(2, 1080, 1920);
    tall.name = "Tall".to_owned();
    tall.keep_black = false;
    let mut s = stage_show(
        with_stages(vec![], vec![stage(1), tall]),
        virtual_host(),
        Some("V1"),
    );
    test_card(&mut s, 1, 42);
    test_card(&mut s, 2, 43);
    // No window before the button.
    assert!(!monitor_listed(&mut s, 1));
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &[[0.5, 0.5]]),
        (None, vec![])
    );
    for n in [1, 2] {
        assert!(matches!(set_monitor(&mut s, n, true), Outcome::Ok(_)));
        assert!(monitor_listed(&mut s, n));
    }
    // The stage's own shape: the stage fills the window.
    let full = [0.0, 0.0, 1.0, 1.0];
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &quadrants_in(full)),
        (Some(42), QUADRANTS.to_vec())
    );
    // A square window: the stage across its width, black bars above and below.
    let square = [0.0, 0.21875, 1.0, 0.78125];
    let (frame, colours) = monitor_shows(&mut s, 1, (400, 400), &quadrants_in(square));
    assert_eq!((frame, colours), (Some(42), QUADRANTS.to_vec()));
    let (_, bars) = monitor_shows(&mut s, 1, (400, 400), &[[0.5, 0.1], [0.5, 0.9]]);
    assert_eq!(bars, vec![BLACK; 2]);
    // A tall stage with no display, in a wide window: bars at the sides, the card between.
    assert_eq!(state(&mut s, 2), Some(RouteState::NoDisplay));
    let wide = [0.341_796_9, 0.0, 0.658_203_1, 1.0];
    let (frame, colours) = monitor_shows(&mut s, 2, (640, 360), &quadrants_in(wide));
    assert_eq!((frame, colours), (Some(43), QUADRANTS.to_vec()));
    let (_, bars) = monitor_shows(&mut s, 2, (640, 360), &[[0.1, 0.5], [0.9, 0.5]]);
    assert_eq!(bars, vec![BLACK; 2]);
    // The button again on an open monitor brings it to the front: still open, still drawn.
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &[[0.25, 0.3]]).0,
        Some(42)
    );
    // The stage's display shows what it showed: a monitor never changes it.
    assert_eq!(probe(&mut s, 1), (Some(42), QUADRANTS.to_vec()));
    // An unknown stage is refused; closing takes the window down.
    let unknown = request(
        &mut s,
        Request::SetStageMonitor {
            stage: stage_id(9),
            open: true,
        },
    );
    assert!(matches!(unknown, Outcome::Error(e) if e.code == ErrorCode::NotFound));
    assert!(matches!(set_monitor(&mut s, 1, false), Outcome::Ok(_)));
    assert!(!monitor_listed(&mut s, 1));
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &[[0.5, 0.5]]),
        (None, vec![])
    );
    assert_eq!(s.stalls(), 0);
}

/// #648 flow: Show Mode → monitors stay as they are; the app quitting closes them. #795 S6: the
/// app's last connection ending (a quit or a crash; the WebSocket server's own test shows it
/// tells the control loop) also takes every stage off its display, its picture kept (the cue
/// plays on unseen), a stage host relaunched meanwhile too; an app connecting again puts the
/// stage back up with its picture.
#[test]
fn show_mode_leaves_monitors_as_they_are_and_the_app_gone_takes_monitors_and_stages_down() {
    let mut s = stage_show(
        with_stages(vec![], vec![stage(1)]),
        virtual_host(),
        Some("V1"),
    );
    test_card(&mut s, 1, 42);
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    assert!(matches!(
        request(&mut s, Request::SetShowMode { on: true }),
        Outcome::Ok(_)
    ));
    assert!(monitor_listed(&mut s, 1), "Show Mode leaves it open");
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &[[0.25, 0.3]]).0,
        Some(42)
    );
    s.deliver(openlab_engine::control::Inbox::AppsGone);
    assert!(s.wait_for(|c| !c.monitor_open(stage_id(1))));
    s.settle_stages();
    assert!(!monitor_listed(&mut s, 1));
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &[[0.5, 0.5]]),
        (None, vec![])
    );
    assert!(logged(&mut s, "monitor windows are closed"));
    // No stage outlives the app: off its display, its own picture kept.
    assert!(s.wait_for(|c| c.route_state(route_id(1)) == Some(&RouteState::Hidden)));
    assert_eq!(display_frame(&mut s, "V1"), None, "nothing on the display");
    assert_eq!(probe(&mut s, 1), (Some(42), QUADRANTS.to_vec()));
    // A stage host relaunched while the app is gone keeps the stage down.
    let first = s.control().stage_host_pid().expect("a running stage host");
    let killed = std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
    s.settle_stages();
    assert_eq!(state(&mut s, 1), Some(RouteState::Hidden));
    // The app back: the stage is up again.
    s.deliver(openlab_engine::control::Inbox::AppConnected { pid: None });
    assert!(s.wait_for(|c| {
        c.route_state(route_id(1))
            .is_some_and(|st| *st != RouteState::Hidden)
    }));
    s.settle_stages();
    assert_eq!(
        state(&mut s, 1),
        Some(RouteState::Shown {
            display: "V1".into()
        })
    );
    test_card(&mut s, 1, 43);
    assert_eq!(display_frame(&mut s, "V1"), Some(43));
    assert_eq!(s.stalls(), 0);
}

/// #642 flow 3: New stage adds a stage with a chosen display or none; rename in place; remove;
/// each one undo step. The stage host follows each step.
#[test]
fn new_rename_and_remove_a_stage_are_one_undo_step_each() {
    let mut s = stage_show(
        with_stages(vec![], vec![stage(1)]),
        virtual_host(),
        Some("V1"),
    );
    // New stage on a new route of its own, which has no display: one step.
    let mut new = stage_sized(2, 1280, 720);
    new.keep_black = false;
    assert!(matches!(
        command(
            &mut s,
            openlab_core::Command::Transaction {
                commands: vec![
                    openlab_core::Command::AddRoute {
                        index: 1,
                        route: OutputRoute::new(route_id(2), "Output 2", 1280, 720),
                        regions: Vec::new(),
                    },
                    openlab_core::Command::AddStage {
                        index: 1,
                        stage: new
                    },
                ]
            }
        ),
        Outcome::Ok(_)
    ));
    s.settle_stages();
    assert_eq!(stage_names(&s), ["Stage 1", "Stage 2"]);
    assert_eq!(state(&mut s, 2), Some(RouteState::NoDisplay));
    // Its display chosen, then renamed in place.
    assert!(matches!(
        request(
            &mut s,
            Request::SetRouteDisplay {
                route: route_id(2),
                display: Some("V2".into()),
                partial: None,
            }
        ),
        Outcome::Ok(_)
    ));
    assert!(matches!(
        command(
            &mut s,
            openlab_core::Command::SetStageProperty {
                id: stage_id(2),
                property: openlab_core::StageProperty::Name {
                    value: "Cyc".into()
                }
            }
        ),
        Outcome::Ok(_)
    ));
    s.settle_stages();
    assert_eq!(stage_names(&s), ["Stage 1", "Cyc"]);
    assert_eq!(
        state(&mut s, 2),
        Some(RouteState::Hidden),
        "keep-black off: hidden while nothing plays, on V2"
    );
    // Removed: gone from the stage host too.
    assert!(matches!(
        command(
            &mut s,
            openlab_core::Command::RemoveStage { id: stage_id(2) }
        ),
        Outcome::Ok(_)
    ));
    s.settle_stages();
    assert_eq!(stage_names(&s), ["Stage 1"]);
    assert_eq!(
        s.control().route_state(route_id(2)),
        Some(&RouteState::Hidden),
        "its route stays, with nothing on it"
    );
    // Each step is one undo step, back to the start.
    undo(&mut s);
    s.settle_stages();
    assert_eq!(stage_names(&s), ["Stage 1", "Cyc"]);
    assert_eq!(
        state(&mut s, 2),
        Some(RouteState::Hidden),
        "back on its display"
    );
    undo(&mut s);
    assert_eq!(stage_names(&s), ["Stage 1", "Stage 2"]);
    undo(&mut s);
    s.settle_stages();
    assert_eq!(stage_names(&s), ["Stage 1"]);
    // A size outside the limits is refused and changes nothing.
    let mut bad = openlab_core::Stage::new(stage_id(3), "Big", 1, 1);
    bad.width = 0;
    match command(
        &mut s,
        openlab_core::Command::AddStage {
            index: 0,
            stage: bad,
        },
    ) {
        Outcome::Error(e) => assert_eq!(e.code, ErrorCode::CommandRefused),
        o => panic!("{o:?}"),
    }
    assert_eq!(stage_names(&s), ["Stage 1"]);
    assert_eq!(s.stalls(), 0);
}

/// #642 flow 8: two stages on the same display: the one on the higher layer is drawn on top;
/// on one layer, the one whose name sorts first (QLab 5 manual p. 227).
#[test]
fn two_stages_on_one_display_stack_by_layer() {
    let mut low = stage(1);
    low.name = "Mary".into();
    let mut high = stage(2);
    high.name = "Angelica".into();
    high.layer = 100;
    let ws = with_stages(vec![], vec![low, high]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(virtual_host());
    for n in [1, 2] {
        c.machine
            .set_route_display(ws.id, route_id(n), Some(mapping("V1")))
            .unwrap();
    }
    let mut s = show_patient(ws, c);
    s.settle_stages();
    test_card(&mut s, 1, 111);
    test_card(&mut s, 2, 222);
    s.settle_stages();
    assert_eq!(display_frame(&mut s, "V1"), Some(222), "layer 100 on top");
    // Mary's layer raised above Angelica's: Mary on top.
    assert!(matches!(
        command(
            &mut s,
            openlab_core::Command::SetStageProperty {
                id: stage_id(1),
                property: openlab_core::StageProperty::Layer { value: 200 }
            }
        ),
        Outcome::Ok(_)
    ));
    s.settle_stages();
    assert_eq!(display_frame(&mut s, "V1"), Some(111), "layer 200 on top");
    // The same layer: Angelica sorts before Mary and is on top.
    assert!(matches!(
        command(
            &mut s,
            openlab_core::Command::SetStageProperty {
                id: stage_id(2),
                property: openlab_core::StageProperty::Layer { value: 200 }
            }
        ),
        Outcome::Ok(_)
    ));
    s.settle_stages();
    assert_eq!(
        display_frame(&mut s, "V1"),
        Some(222),
        "same layer: name order"
    );
    assert_eq!(s.stalls(), 0);
}

/// The shipped (windowed) stage host ends when the engine's pipe closes: it answers `hello`,
/// then exits as soon as its input ends. It is given no stage, so it opens no window.
#[test]
fn the_windowed_stage_host_exits_when_its_input_closes() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    let mut child = Command::new(STAGE_HOST)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"type":"hello","version":{LINK_VERSION}}}"#).unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert!(line.contains(r#""type":"hello""#), "{line}");
    let pid = child.id();
    drop(stdin);
    // A counted wait (each check runs `kill -0`): one that does not exit fails, never hangs.
    let status = (0..20_000).find_map(|_| {
        let done = child.try_wait().unwrap();
        if done.is_none() {
            let _ = alive(pid);
        }
        done
    });
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        panic!("the stage host did not exit when its input closed");
    };
    assert!(status.success(), "{status:?}");
    assert!(!alive(pid));
}

/// Kills and reaps a child process when dropped, so a failed test leaves nothing running.
struct Reaped(std::process::Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The test-support engine binary `cargo test --workspace` builds beside the stage host,
/// refused when missing or older than the engine's sources (another crate's binary is not
/// rebuilt for this crate's tests).
fn test_engine() -> PathBuf {
    let engine = std::path::Path::new(STAGE_HOST).with_file_name("openlab-engine");
    let built = std::fs::metadata(&engine)
        .and_then(|m| m.modified())
        .unwrap_or_else(|_| {
            panic!(
                "{} is missing: run `cargo build -p openlab-engine --features test-support`",
                engine.display()
            )
        });
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut newest = None;
    let mut dirs: Vec<PathBuf> = ["core", "audio", "engine"]
        .iter()
        .map(|c| crates.join(c).join("src"))
        .collect();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if let Ok(t) = entry.metadata().and_then(|m| m.modified()) {
                newest = newest.max(Some(t));
            }
        }
    }
    assert!(
        newest.is_none_or(|t| t <= built),
        "{} is older than the engine's sources: run `cargo build -p openlab-engine --features test-support`",
        engine.display()
    );
    engine
}

/// An engine killed outright (SIGKILL: no shutdown, no `quit`) takes its stage host with it:
/// the stage host's input closes and it ends.
#[test]
fn a_killed_engine_leaves_no_stage_host_behind() {
    use std::process::{Command, Stdio};
    let engine = test_engine();
    let dir = tempfile::tempdir().unwrap();
    let child = Command::new(&engine)
        .args([
            "--virtual-device",
            "stepped",
            "--virtual-displays",
            "V1:64x36",
        ])
        .arg("--app-support")
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut child = Reaped(child);
    let engine_pid = child.0.id();
    // Its stage host appears as its child (bounded by a count of checks, no clock); an engine
    // that ends first (one built without test support refuses `--virtual-displays`) fails.
    let stage = (0..20_000)
        .find_map(|_| {
            if let Some(status) = child.0.try_wait().unwrap() {
                panic!("the engine ended at start ({status}): is it a test-support build?");
            }
            child_named(engine_pid, "openlab-stage")
        })
        .expect("the engine started no stage host");
    let killed = Command::new("kill")
        .args(["-9", &engine_pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let _ = child.0.wait();
    assert!(
        gone_within(stage, 20_000),
        "stage host {stage} outlived its engine"
    );
}

/// The pid of a child of `parent` whose command is `name`, if there is one now.
fn child_named(parent: u32, name: &str) -> Option<u32> {
    let out = std::process::Command::new("pgrep")
        .args(["-P", &parent.to_string(), name])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .and_then(|l| l.trim().parse().ok())
}

/// A stage host that sends a burst of state changes (under the kill threshold) and states for
/// stages it was never given: the engine keeps only the stages it sent and puts at most a
/// second's budget of report lines in the show log.
#[test]
fn a_stage_host_reporting_in_a_burst_neither_floods_the_log_nor_grows_memory() {
    let known = route_id(1).to_string();
    let script = format!(
        r#"printf '{{"type":"hello","version":{LINK_VERSION},"pid":1,"video":true}}\n'
i=0
while [ $i -lt 1000 ]; do
  if [ $((i % 2)) -eq 0 ]; then s=no_display; else s=hidden; fi
  printf '{{"type":"route_status","route":"{known}","state":{{"state":"%s"}}}}\n' $s
  i=$((i+1))
done
i=0
while [ $i -lt 900 ]; do
  printf '{{"type":"route_status","route":"00000000-0000-0000-0000-%012d","state":{{"state":"hidden"}}}}\n' $((i+100000))
  i=$((i+1))
done
printf '{{"type":"displays","displays":[{{"id":"END","name":"End","width":8,"height":8}}]}}\n'
cat > /dev/null"#
    );
    let mut host = host_config(&["-c", &script]);
    host.program = PathBuf::from("/bin/sh");
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    // One second of report budget for the whole burst, whatever the machine's speed.
    let clock = openlab_engine::control::ManualClock::new(1_000);
    c.clock = clock.clock();
    let mut s = show_patient(ws, c);
    assert!(s.wait_for(|c| c.displays().iter().any(|d| d.id == "END")));
    let out = s.take_outbound();
    let lines = out
        .iter()
        .filter(|m| matches!(m, ServerMessage::Log { message, .. } if message.starts_with("output route 'Output 1'")))
        .count();
    assert!((1..=20).contains(&lines), "{lines} report lines");
    let dropped = |out: &[ServerMessage]| {
        out.iter().find_map(|m| match m {
            ServerMessage::Log { message, .. } => message
                .strip_suffix(" more video output reports were not logged")
                .and_then(|n| n.parse::<usize>().ok()),
            _ => None,
        })
    };
    assert_eq!(dropped(&out), None, "said before the second is over");
    // Quiet after the burst: the dropped lines are still said once the second is over.
    clock.advance(1_000);
    s.tick();
    let said = dropped(&s.take_outbound());
    assert!(
        said.is_some_and(|n| n >= 1000 - lines),
        "dropped lines said: {said:?}"
    );
    assert_eq!(
        s.control().stage_states_known(),
        1,
        "only the stage it was given"
    );
}

/// Starts long ago do not count against a crash now: four quick exits at load-in, a healthy
/// run longer than the restart window, then a kill, and the stage host is relaunched at once
/// (it used to pause video output for the retry time).
#[test]
fn a_crash_after_a_long_healthy_run_is_relaunched_at_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("starts");
    let script = format!(
        "n=$(cat '{c}' 2>/dev/null || echo 0); n=$((n+1)); echo $n > '{c}'; \
         if [ $n -le 4 ]; then exit 0; fi; exec '{STAGE_HOST}' --virtual-displays V1:64x36",
        c = count.display()
    );
    let mut host = host_config(&["-c", &script]);
    host.program = PathBuf::from("/bin/sh");
    host.max_restarts = 5;
    host.restart_window = Duration::from_secs(60);
    host.retry_after = Duration::from_secs(3600);
    let base = std::time::Instant::now();
    let offset = Arc::new(AtomicU64::new(0));
    let reading = Arc::clone(&offset);
    host.clock = openlab_engine::stage::StageClock::from_fn(move || {
        base + Duration::from_secs(reading.load(Ordering::SeqCst))
    });
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    let mut s = show_patient(ws, c);
    assert!(s.wait_for(|c| c.stage_host_pid().is_some()));
    let first = s.control().stage_host_pid().unwrap();
    // Two minutes of healthy running, then it is killed.
    offset.store(120, Ordering::SeqCst);
    let killed = std::process::Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(s.wait_for(|c| c.stage_host_pid().is_some_and(|p| p != first)));
}

/// The latest `video_outputs` push among `messages`: its displays and its stages' states.
fn last_push(messages: &[ServerMessage]) -> Option<(Vec<String>, Vec<Option<RouteState>>)> {
    messages.iter().rev().find_map(|m| match m {
        ServerMessage::VideoOutputs {
            displays, routes, ..
        } => Some((
            displays.iter().map(|d| d.id.clone()).collect(),
            routes.iter().map(|e| e.state.clone()).collect(),
        )),
        _ => None,
    })
}

/// A connection that binds after the last push still learns where the stages are: every
/// snapshot of the doc (the one taken on bind too) is followed by its `video_outputs`, even with
/// nothing changed and within the least gap between pushes. It goes out as a broadcast, never as
/// a reply: a connection writes broadcasts ahead of replies, so a reply could land after a newer
/// push and leave the client with the older state.
#[test]
fn a_snapshot_is_followed_by_the_video_outputs() {
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(virtual_host());
    let clock = openlab_engine::control::ManualClock::new(10_000);
    c.clock = clock.clock();
    let mut s = show_patient(ws, c);
    s.settle_stages();
    clock.advance(200);
    s.tick();
    assert!(last_push(&s.take_outbound()).is_some(), "the first push");
    // Nothing changes and the clock stands still: only the snapshot asks for a push.
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::Snapshot,
    });
    assert!(
        !replies
            .iter()
            .any(|m| matches!(m, ServerMessage::VideoOutputs { .. })),
        "not a reply: {replies:?}"
    );
    // Pushed with the snapshot, before any tick.
    let (displays, states) = last_push(&s.take_outbound()).expect("pushed after the snapshot");
    assert_eq!(displays, ["V1", "V2"]);
    assert_eq!(states, [Some(RouteState::NoDisplay)]);
}

/// #642: the app need not poll: a display unplugged and back, and a stage's display chosen,
/// each reach the workspace's connections as a `video_outputs` push.
#[test]
fn display_and_stage_changes_are_pushed_to_the_workspace() {
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(virtual_host());
    let clock = openlab_engine::control::ManualClock::new(10_000);
    c.clock = clock.clock();
    let mut s = show_patient(ws, c);
    s.settle_stages();
    clock.advance(200);
    s.tick();
    let first = last_push(&s.take_outbound()).expect("a push once the stage host reported");
    assert_eq!(first.0, ["V1", "V2"]);
    assert_eq!(first.1, [Some(RouteState::NoDisplay)]);
    // Its display chosen: pushed (after the least gap between pushes).
    assert!(matches!(
        request(
            &mut s,
            Request::SetRouteDisplay {
                route: route_id(1),
                display: Some("V1".into()),
                partial: None,
            }
        ),
        Outcome::Ok(_)
    ));
    s.settle_stages();
    clock.advance(200);
    s.tick();
    let shown = last_push(&s.take_outbound()).expect("pushed after the choice");
    assert_eq!(
        shown.1,
        [Some(RouteState::Shown {
            display: "V1".into()
        })]
    );
    // V1 unplugged: pushed with the stage missing its display.
    s.control_mut()
        .set_virtual_displays(vec![virtual_display("V2", 1280, 720)]);
    let missing = RouteState::DisplayMissing {
        display: "V1".into(),
    };
    assert!(s.wait_for(|c| c.route_state(route_id(1)) == Some(&missing)));
    clock.advance(200);
    s.tick();
    let gone = last_push(&s.take_outbound()).expect("pushed after the unplug");
    assert_eq!(gone.0, ["V2"]);
    assert_eq!(gone.1, [Some(missing)]);
    // Nothing new: nothing pushed.
    clock.advance(200);
    s.tick();
    assert_eq!(last_push(&s.take_outbound()), None);
}

/// A stage host reporting in a burst reaches clients as at most one push per least gap.
#[test]
fn a_reporting_burst_is_pushed_at_most_once_per_gap() {
    let known = route_id(1).to_string();
    let script = format!(
        r#"printf '{{"type":"hello","version":{LINK_VERSION},"pid":1,"video":true}}\n'
i=0
while [ $i -lt 1000 ]; do
  if [ $((i % 2)) -eq 0 ]; then s=no_display; else s=hidden; fi
  printf '{{"type":"route_status","route":"{known}","state":{{"state":"%s"}}}}\n' $s
  i=$((i+1))
done
printf '{{"type":"displays","displays":[{{"id":"END","name":"End","width":8,"height":8}}]}}\n'
cat > /dev/null"#
    );
    let mut host = host_config(&["-c", &script]);
    host.program = PathBuf::from("/bin/sh");
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    c.clock = openlab_engine::control::ManualClock::new(1_000).clock();
    let mut s = show_patient(ws, c);
    assert!(s.wait_for(|c| c.displays().iter().any(|d| d.id == "END")));
    let pushes = s
        .take_outbound()
        .iter()
        .filter(|m| matches!(m, ServerMessage::VideoOutputs { .. }))
        .count();
    assert!(pushes <= 1, "{pushes} pushes in one gap");
}

/// A stage host that never answers `hello` is killed and does not hold the engine.
#[test]
fn a_silent_stage_host_is_killed_after_the_answer_time() {
    let mut host = host_config(&["-c", "cat > /dev/null"]);
    host.program = PathBuf::from("/bin/sh");
    host.hello_within = Duration::from_millis(200);
    host.max_restarts = 1;
    host.retry_after = Duration::from_secs(3600);
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(host);
    c.push_log = true;
    let mut s = show_patient(ws, c);
    let mut seen = false;
    for _ in 0..500 {
        s.tick();
        seen |= logged(&mut s, "did not answer hello");
        if seen {
            break;
        }
        s.wait_step();
    }
    assert!(seen);
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether `pid` is gone within `tries` checks (a hang guard: each check runs `kill -0`, so this
/// bounds the wait without reading a clock).
fn gone_within(pid: u32, tries: usize) -> bool {
    (0..tries).any(|_| !alive(pid))
}

/// Routine clocks never get a stage host stopped as not reading: the engine can send them far
/// faster than real time (an offline run, a stage host busy for a moment), and those that do
/// not fit are dropped. Other lines that do not fit still stop it.
#[test]
fn routine_clocks_never_get_a_busy_stage_host_stopped() {
    use openlab_core::stage_link::ToStage;
    use openlab_engine::stage::{StageEvent, StageHost};
    // Answers hello, then never reads again.
    let script =
        r#"read line; echo '{"type":"hello","version":LINK,"pid":1,"video":true}'; exec sleep 600"#
            .replace("LINK", &LINK_VERSION.to_string());
    let mut config = host_config(&["-c", &script]);
    config.program = PathBuf::from("/bin/sh");
    config.answer_within = Duration::from_secs(3600);
    config.max_restarts = 1;
    config.retry_after = Duration::from_secs(3600);
    let (tx, rx) = crossbeam_channel::unbounded();
    let host = StageHost::start(
        config,
        std::sync::Arc::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .unwrap();
    let started = (0..100)
        .filter_map(|_| rx.recv_timeout(Duration::from_millis(100)).ok())
        .any(|e| matches!(e, StageEvent::Started { .. }));
    assert!(started, "no hello");
    for sample in 0..5000u64 {
        host.routine_clock(ToStage::Clock {
            sample: sample * 480,
            rate: 48_000,
        });
    }
    // The first stop reported within `wait`, other events skipped.
    let stopped = |rx: &crossbeam_channel::Receiver<StageEvent>, wait: Duration| {
        let deadline = std::time::Instant::now() + wait;
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(StageEvent::Stopped { reason, .. }) => return Some(reason),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
        None
    };
    assert_eq!(stopped(&rx, Duration::from_millis(500)), None);
    // Far more than any pipe buffer and the write queue hold.
    for _ in 0..20_000 {
        host.picture(ToStage::Unload { picture: 1 });
    }
    let reason = stopped(&rx, Duration::from_secs(10)).expect("stopped as not reading");
    assert!(reason.contains("stopped reading"), "{reason}");
}

/// A blocking WebSocket connection to a real engine process.
type Socket = tokio_tungstenite::tungstenite::WebSocket<std::net::TcpStream>;

/// A connection to the engine on `port` that has said hello (bound to `doc`, or the app
/// connection) and been welcomed: the welcome's snapshot, if any.
fn connect(
    port: u16,
    token: &str,
    doc: Option<openlab_core::protocol::DocId>,
) -> (Socket, Option<openlab_core::protocol::Snapshot>) {
    use tokio_tungstenite::tungstenite::{Message, client};
    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    // A hang guard on every read: the engine answers within milliseconds.
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let (mut ws, _) = client(format!("ws://127.0.0.1:{port}"), stream).unwrap();
    let hello = ClientMessage::Hello {
        protocol_version: openlab_core::protocol::PROTOCOL_VERSION,
        token: token.into(),
        client_name: "force-quit test".into(),
        workspace: doc,
        pid: None,
    };
    ws.send(Message::text(
        openlab_core::protocol::encode_client(&hello).unwrap(),
    ))
    .unwrap();
    loop {
        if let ServerMessage::Welcome { snapshot, .. } = next_message(&mut ws) {
            return (ws, snapshot.map(|s| *s));
        }
    }
}

fn next_message(ws: &mut Socket) -> ServerMessage {
    loop {
        match ws.read().unwrap() {
            tokio_tungstenite::tungstenite::Message::Text(text) => {
                return openlab_core::protocol::decode_server(&text).unwrap();
            }
            _ => continue,
        }
    }
}

/// Sends `message` (built with its id) and reads until its `result`.
fn call(
    ws: &mut Socket,
    id: u64,
    message: impl FnOnce(openlab_core::protocol::RequestId) -> ClientMessage,
) -> Outcome {
    let id = openlab_core::protocol::RequestId(id);
    let text = openlab_core::protocol::encode_client(&message(id)).unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::text(text))
        .unwrap();
    loop {
        if let ServerMessage::Result { id: got, outcome } = next_message(ws)
            && got == id
        {
            return outcome;
        }
    }
}

/// #795 S6 (replacing #642's picture left up): the app is force-quit while a cue plays → its
/// stage comes down (no stage outlives the app) and the engine keeps playing; the app back (the
/// engine relaunches it) → the picture is up again where the cue is. A real (test-support)
/// engine process on its stepped virtual device runs its stage host on a virtual display; the
/// app's connections (its app connection and its workspace's) end without `goodbye`, as a
/// force-quit's do (the process gone, its sockets closed). A workspace connection made
/// afterwards finds the stage hidden and the cue still running; once an app connects again the
/// stage is shown with the cue's picture, and the cue ends on its time with the stage black.
#[test]
fn the_app_force_quit_while_a_cue_plays_takes_its_stage_down_until_the_app_is_back() {
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    let engine = test_engine();
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("card.png");
    let made = show::spin::output_within(
        Command::new(STAGE_HOST)
            .arg("--make-test-media")
            .arg("png")
            .arg(&png),
        SLOW_MACHINE,
    );
    assert!(made.status.success(), "{made:?}");
    // A still of the test card for 2 s on stage 1, which keeps black and is shown on V1.
    let still = openlab_core::Cue {
        kind: openlab_core::CueKind::Video {
            media: Some(openlab_core::MediaRef::new(png.to_str().unwrap())),
            stage: Some(stage_id(1)),
            duration: Some(2.0),
            geometry: Default::default(),
            timing: Default::default(),
            sound: Default::default(),
        },
        ..show::cue(1, openlab_core::CueKind::Memo)
    };
    let ws = with_stages(vec![still], vec![stage(1)]);
    let show_file = dir.path().join("show.openlab");
    std::fs::write(&show_file, openlab_core::save_show(&ws).unwrap()).unwrap();
    let mut machine = openlab_core::MachineSettings::default();
    let mut display = mapping("V1");
    (display.width, display.height) = (192, 108);
    machine
        .set_route_display(ws.id, route_id(1), Some(display))
        .unwrap();
    std::fs::create_dir_all(dir.path().join("openLab")).unwrap();
    std::fs::write(
        dir.path().join("openLab").join("settings.json"),
        openlab_core::save_settings(&machine).unwrap(),
    )
    .unwrap();
    let child = Command::new(&engine)
        .args([
            "--virtual-device",
            "stepped",
            "--virtual-displays",
            "V1:192x108",
        ])
        .arg("--app-support")
        .arg(dir.path())
        .arg("--open")
        .arg(&show_file)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = Reaped(child);
    // Its errors read all along on a thread of their own, so a full pipe never blocks it.
    let stderr = std::io::BufReader::new(child.0.stderr.take().unwrap());
    let (lines_tx, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in stderr.lines().map_while(Result::ok) {
            let _ = lines_tx.send(line);
        }
    });
    let (mut port, mut doc) = (None, None);
    while port.is_none() || doc.is_none() {
        let line = lines
            .recv_timeout(SLOW_MACHINE)
            .expect("the engine did not say it was listening with the show open");
        if let Some(p) = line.split("listening on 127.0.0.1:").nth(1) {
            port = p.trim().parse::<u16>().ok();
        }
        if let Some(n) = line.split("(doc ").nth(1) {
            doc = n.trim_end_matches(')').parse::<u64>().ok();
        }
        assert!(!line.contains("could not open"), "{line}");
    }
    let (port, doc) = (
        port.expect("listening"),
        openlab_core::protocol::DocId(doc.expect("opened")),
    );
    let file: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join("openLab").join("engine.json")).unwrap(),
    )
    .unwrap();
    let token = file["token"].as_str().unwrap().to_owned();
    let advance = |ws: &mut Socket, id: u64, seconds: f64| {
        let frames = (seconds * 48_000.0) as u64;
        let outcome = call(ws, id, |id| ClientMessage::Request {
            id,
            request: Request::Advance { frames },
        });
        assert!(matches!(outcome, Outcome::Ok(_)), "{outcome:?}");
    };
    let shows = |ws: &mut Socket, id: u64| match call(ws, id, |id| ClientMessage::Request {
        id,
        request: Request::StageProbe {
            stage: stage_id(1),
            points: vec![[0.25, 0.3]],
        },
    }) {
        Outcome::Ok(body) => match body.data {
            Some(ResultData::StageProbe { frame, colours }) => (frame, colours),
            other => panic!("{other:?}"),
        },
        // The engine's log says why: a stage host stopped is logged with its reason.
        Outcome::Error(e) => panic!("{e:?}; the engine's log:\n{}", engine_log(ws, id + 500)),
    };
    // The app: its app connection and the workspace's. GO, and the card is up.
    let (mut app, _) = connect(port, &token, None);
    let (mut window, _) = connect(port, &token, Some(doc));
    advance(&mut app, 1, 0.0);
    // The stage host starts beside the engine: wait (a count of round trips, no clock) until
    // it has said where the stage is: hidden, as no picture has played on it since the show
    // opened (#708: nothing covers a display before then).
    let hidden = Some(RouteState::Hidden);
    let up = (0..20_000u64).any(|n| {
        let outcome = call(&mut window, 1_000 + n, |id| ClientMessage::Request {
            id,
            request: Request::ListRouteDisplays,
        });
        matches!(outcome, Outcome::Ok(body) if matches!(&body.data,
            Some(ResultData::RouteDisplays { routes, .. }) if routes.first().map(|e| &e.state) == Some(&hidden)))
    });
    assert!(up, "the stage host never said where the stage is");
    let go = call(&mut window, 2, |id| ClientMessage::Transport {
        id,
        action: TransportAction::Go { list: list_id() },
    });
    assert!(matches!(go, Outcome::Ok(_)), "{go:?}");
    advance(&mut app, 3, 0.5);
    assert_eq!(shows(&mut window, 4), (Some(0), vec![QUADRANTS[0]]));
    // Force-quit: both connections just end.
    drop(window);
    drop(app);
    // The stage comes down (a count of round trips, no clock); the engine plays on.
    let (mut window, snapshot) = connect(port, &token, Some(doc));
    let state_is = |ws: &mut Socket, from: u64, want: &Option<RouteState>| {
        (0..20_000u64).any(|n| {
            let outcome = call(ws, from + n, |id| ClientMessage::Request {
                id,
                request: Request::ListRouteDisplays,
            });
            matches!(outcome, Outcome::Ok(body) if matches!(&body.data,
                Some(ResultData::RouteDisplays { routes, .. }) if routes.first().map(|e| &e.state) == Some(want)))
        })
    };
    assert!(
        state_is(&mut window, 10_000, &hidden),
        "the stage came down with the app"
    );
    let running =
        snapshot.expect("a snapshot").cue_states.iter().any(|e| {
            e.cue == show::id(1) && e.state == openlab_core::protocol::WireCueState::Running
        });
    assert!(running, "the cue plays on");
    advance(&mut window, 5, 0.5);
    // The app back: the stage is shown again with the cue's picture.
    let (mut app, _) = connect(port, &token, None);
    let shown = Some(RouteState::Shown {
        display: "V1".into(),
    });
    assert!(
        state_is(&mut window, 40_000, &shown),
        "the stage is up again with the app"
    );
    assert_eq!(
        shows(&mut window, 6),
        (Some(0), vec![QUADRANTS[0]]),
        "the picture is up again"
    );
    // And it ends on its time: black then, never a frozen frame.
    advance(&mut app, 7, 1.1);
    assert_eq!(shows(&mut window, 8), (None, vec![BLACK]));
    assert!(child.0.try_wait().unwrap().is_none(), "the engine runs on");
}

/// The engine's newest show-log records (show time, level, message), asked on `ws` as
/// request `id`: a stage host that stops is logged with why before its probe is answered.
fn engine_log(ws: &mut Socket, id: u64) -> String {
    let outcome = call(ws, id, |id| ClientMessage::Request {
        id,
        request: Request::LogTail { max: Some(40) },
    });
    let Outcome::Ok(body) = outcome else {
        return format!("{outcome:?}");
    };
    let Some(ResultData::LogTail { entries, .. }) = body.data else {
        return format!("{:?}", body.data);
    };
    (entries.iter())
        .map(|e| format!("{:?} {:?} {}", e.show_time, e.level, e.message))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A show of `ws` with a stage host, `stage 1` on V1, on this machine's `settings`.
fn monitor_show(ws: Workspace, settings: openlab_core::MachineSettings) -> OfflineShow {
    let mut c: ControlConfig = config(&ws);
    c.stage_host = Some(virtual_host());
    c.machine = settings;
    c.machine
        .set_route_display(ws.id, route_id(1), Some(mapping("V1")))
        .unwrap();
    let mut s = show_patient(ws, c);
    s.settle_stages();
    assert_eq!(s.stalls(), 0, "the stage host did not settle");
    s
}

/// The operator does `action` to window `window` of stage `n`'s monitor.
fn monitor_ui(
    s: &mut OfflineShow,
    n: u128,
    window: u32,
    action: openlab_core::stage_link::MonitorUi,
) {
    s.control().monitor_ui(stage_id(n), window, action);
}

/// The operator puts window `window` of stage `n`'s monitor at `x`, `y`, `width` x `height`.
fn monitor_frame(s: &mut OfflineShow, n: u128, window: u32, [x, y, width, height]: [i32; 4]) {
    monitor_ui(
        s,
        n,
        window,
        openlab_core::stage_link::MonitorUi::Frame {
            x,
            y,
            width: u32::try_from(width).unwrap(),
            height: u32::try_from(height).unwrap(),
        },
    );
}

fn monitor_float(s: &mut OfflineShow, n: u128, window: u32, on: bool) {
    monitor_ui(
        s,
        n,
        window,
        openlab_core::stage_link::MonitorUi::Float { on },
    );
}

/// Waits for the engine to keep stage `n`'s monitor layout as `float` and `frame`.
#[track_caller]
fn monitor_kept(s: &mut OfflineShow, n: u128, float: bool, [x, y, width, height]: [i32; 4]) {
    let want = openlab_core::stage_link::MonitorLayout {
        float,
        x,
        y,
        width: u32::try_from(width).unwrap(),
        height: u32::try_from(height).unwrap(),
    };
    assert!(
        s.wait_for(|c| c.saved_monitor_layout(stage_id(n)) == Some(want)),
        "kept {:?}, wanted {want:?}",
        s.control().saved_monitor_layout(stage_id(n))
    );
}

/// #757 flows: a monitor window's float option (the check box shows its state) keeps it above
/// openLab's windows while the operator works in them, and only while openLab's app is the front
/// application: another application's windows are never covered. Off, it is among the windows.
#[test]
fn a_floating_monitor_stays_above_the_app_windows_only_while_the_app_is_in_front() {
    let mut s = monitor_show(
        with_stages(vec![], vec![stage(1)]),
        openlab_core::MachineSettings::default(),
    );
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    let w = s.monitor_windows(stage_id(1));
    assert_eq!(w.len(), 1);
    assert!(!w[0].float && !w[0].above, "off: among the windows");
    monitor_float(&mut s, 1, 0, true);
    let w = s.monitor_windows(stage_id(1));
    assert!(w[0].float, "the box shows it is ticked");
    assert!(
        w[0].above,
        "above the app's windows while the operator works"
    );
    // The operator switches to another application: the monitor drops below its windows but
    // keeps its box ticked, and returns above when openLab is front again.
    s.control().operator_front(false);
    let w = s.monitor_windows(stage_id(1));
    assert!(w[0].float && !w[0].above);
    s.control().operator_front(true);
    assert!(s.monitor_windows(stage_id(1))[0].above);
    monitor_float(&mut s, 1, 0, false);
    let w = s.monitor_windows(stage_id(1));
    assert!(!w[0].float && !w[0].above);
    assert_eq!(s.stalls(), 0);
}

/// #757 flows: the float setting and the position and size are remembered when the monitor is
/// closed and opened again from the menu, on the same place.
#[test]
fn a_monitor_reopens_floating_at_the_position_and_size_it_was_closed_at() {
    let mut s = monitor_show(
        with_stages(vec![], vec![stage(1)]),
        openlab_core::MachineSettings::default(),
    );
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    // Placed by the system first, then moved, resized and floated by the operator.
    monitor_frame(&mut s, 1, 0, [50, 60, 640, 360]);
    monitor_frame(&mut s, 1, 0, [300, 200, 500, 300]);
    monitor_float(&mut s, 1, 0, true);
    monitor_kept(&mut s, 1, true, [300, 200, 500, 300]);
    // Closed (the engine hears it), then opened again from the button.
    monitor_ui(&mut s, 1, 0, openlab_core::stage_link::MonitorUi::Close);
    assert!(s.wait_for(|c| !c.monitor_open(stage_id(1))));
    s.settle_stages();
    assert!(s.monitor_windows(stage_id(1)).is_empty());
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    let w = s.monitor_windows(stage_id(1));
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].frame, Some([300, 200, 500, 300]));
    assert!(w[0].float && w[0].above);
    // Closed by the button itself and opened again: the same.
    assert!(matches!(set_monitor(&mut s, 1, false), Outcome::Ok(_)));
    s.settle_stages();
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    assert_eq!(
        s.monitor_windows(stage_id(1))[0].frame,
        Some([300, 200, 500, 300])
    );
    assert_eq!(s.stalls(), 0);
}

/// #757 flows: the clone button opens a second monitor of the stage beside the first, drawing the
/// same stage; closing one leaves the other running; each has its own float option and size, and
/// moving or resizing one does not move the other.
#[test]
fn the_clone_button_opens_a_second_monitor_with_its_own_float_and_size() {
    let mut s = monitor_show(
        with_stages(vec![], vec![stage(1)]),
        openlab_core::MachineSettings::default(),
    );
    test_card(&mut s, 1, 42);
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    monitor_frame(&mut s, 1, 0, [100, 100, 640, 360]);
    monitor_ui(&mut s, 1, 0, openlab_core::stage_link::MonitorUi::Clone);
    let two = s.monitor_windows(stage_id(1));
    assert_eq!(two.len(), 2, "a second monitor of the same stage");
    assert_eq!(two[0].frame, Some([100, 100, 640, 360]));
    assert_eq!(two[1].frame, Some([124, 76, 640, 360]), "beside the first");
    assert!(monitor_listed(&mut s, 1), "still one monitor of the stage");
    // Both show the stage's frames (the one test card), as the stage's monitor does.
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &[[0.25, 0.3]]).0,
        Some(42)
    );
    // The clone has its own float option and size; the first does not move.
    monitor_float(&mut s, 1, 1, true);
    monitor_frame(&mut s, 1, 1, [700, 300, 320, 180]);
    let two = s.monitor_windows(stage_id(1));
    assert_eq!(two[0].frame, Some([100, 100, 640, 360]));
    assert!(!two[0].float && !two[0].above);
    assert_eq!(two[1].frame, Some([700, 300, 320, 180]));
    assert!(two[1].float && two[1].above);
    // Closing one leaves the other running and the monitor open.
    monitor_ui(&mut s, 1, 0, openlab_core::stage_link::MonitorUi::Close);
    let one = s.monitor_windows(stage_id(1));
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].frame, Some([700, 300, 320, 180]));
    assert!(s.control().monitor_open(stage_id(1)));
    assert_eq!(
        monitor_shows(&mut s, 1, (640, 360), &[[0.25, 0.3]]).0,
        Some(42)
    );
    // The last one closing closes the monitor.
    monitor_ui(&mut s, 1, 0, openlab_core::stage_link::MonitorUi::Close);
    assert!(s.wait_for(|c| !c.monitor_open(stage_id(1))));
    assert_eq!(s.stalls(), 0);
}

/// #757 flows: a position remembered on a display that is no longer connected (or now off every
/// screen) opens the monitor fully on a connected display.
#[test]
fn a_monitor_remembered_on_a_display_that_is_gone_opens_on_a_connected_one() {
    let ws = with_stages(vec![], vec![stage(1)]);
    let mut machine = openlab_core::MachineSettings::default();
    // On V2 (to the right of V1), then V2 is unplugged; far off every screen too.
    machine
        .set_monitor_layout(
            ws.id,
            stage_id(1),
            openlab_core::stage_link::MonitorLayout {
                float: false,
                x: 2000,
                y: 100,
                width: 640,
                height: 360,
            },
        )
        .unwrap();
    let mut s = monitor_show(ws, machine);
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    assert_eq!(
        s.monitor_windows(stage_id(1))[0].frame,
        Some([2000, 100, 640, 360]),
        "V2 is connected: where it was"
    );
    assert!(matches!(set_monitor(&mut s, 1, false), Outcome::Ok(_)));
    s.settle_stages();
    s.control_mut()
        .set_virtual_displays(vec![virtual_display("V1", 1920, 1080)]);
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    let [x, y, w, h] = s.monitor_windows(stage_id(1))[0].frame.unwrap();
    assert!(
        x >= 0 && y >= 0 && x + w <= 1920 && y + h <= 1080,
        "fully on V1: {x} {y} {w} {h}"
    );
    assert_eq!((w, h), (640, 360), "its size kept");
    assert_eq!(s.stalls(), 0);
}

/// #757 flows: position and float are kept in this machine's settings (not the show file): a
/// workspace reopened or the app restarted finds them, another stage has its own.
#[test]
fn monitor_position_and_float_come_back_after_a_restart_per_stage() {
    let ws = with_stages(vec![], vec![stage(1), stage_sized(2, 1280, 720)]);
    let mut s = monitor_show(ws.clone(), openlab_core::MachineSettings::default());
    for n in [1, 2] {
        assert!(matches!(set_monitor(&mut s, n, true), Outcome::Ok(_)));
    }
    s.settle_stages();
    monitor_frame(&mut s, 1, 0, [10, 10, 640, 360]);
    monitor_frame(&mut s, 2, 0, [10, 10, 640, 360]);
    monitor_frame(&mut s, 1, 0, [120, 130, 600, 340]);
    monitor_float(&mut s, 1, 0, true);
    monitor_frame(&mut s, 2, 0, [900, 400, 320, 180]);
    monitor_kept(&mut s, 1, true, [120, 130, 600, 340]);
    monitor_kept(&mut s, 2, false, [900, 400, 320, 180]);
    // What settings.json would hold, as a restart reads it.
    let text = openlab_core::save_settings(s.control().machine_settings()).unwrap();
    assert!(!text.contains("format_version"), "not the show file");
    let loaded = openlab_core::load_settings(&text);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    drop(s);
    let mut s = monitor_show(ws, loaded.settings);
    for n in [1, 2] {
        assert!(matches!(set_monitor(&mut s, n, true), Outcome::Ok(_)));
    }
    s.settle_stages();
    let first = s.monitor_windows(stage_id(1))[0];
    let second = s.monitor_windows(stage_id(2))[0];
    assert_eq!(first.frame, Some([120, 130, 600, 340]));
    assert!(first.float && first.above);
    assert_eq!(second.frame, Some([900, 400, 320, 180]), "its own place");
    assert!(!second.float);
    assert_eq!(s.stalls(), 0);
}

/// #757 flows: in Show Mode (view windows are not edits) float and clone still work.
#[test]
fn float_and_clone_still_work_in_show_mode() {
    let mut s = monitor_show(
        with_stages(vec![], vec![stage(1)]),
        openlab_core::MachineSettings::default(),
    );
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    s.settle_stages();
    monitor_frame(&mut s, 1, 0, [100, 100, 640, 360]);
    assert!(matches!(
        request(&mut s, Request::SetShowMode { on: true }),
        Outcome::Ok(_)
    ));
    monitor_float(&mut s, 1, 0, true);
    monitor_ui(&mut s, 1, 0, openlab_core::stage_link::MonitorUi::Clone);
    let two = s.monitor_windows(stage_id(1));
    assert_eq!(two.len(), 2);
    assert!(two[0].above && two[1].above);
    // The button of an open monitor in Show Mode brings it forward, not refused.
    assert!(matches!(set_monitor(&mut s, 1, true), Outcome::Ok(_)));
    // A float tick and a move in Show Mode are kept for the next opening.
    monitor_frame(&mut s, 1, 0, [150, 150, 640, 360]);
    monitor_kept(&mut s, 1, true, [150, 150, 640, 360]);
    assert_eq!(s.stalls(), 0);
}
