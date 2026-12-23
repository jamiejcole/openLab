// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Collaboration between two real engines (NET-06): the show computer's, and one that joins its
//! show and has a show of its own open. Both on their stepped virtual device, over the loopback.
//! What no engine does (floods, hostile bytes, stalls) is in the relay's unit tests.

use openlab_core::protocol::{
    ClientMessage, DocId, ErrorCode, GuestEntry, LogLevel, Outcome, RemoteLink, RemoteShowState,
    Request, RequestId, ResultData, ServerMessage, Snapshot, TransportAction, WireCueState,
    WorkspaceInfo,
};
use openlab_core::{CollabCode, CollabRights, Command, CueProperty, guest_message};

use crate::common::Engine;
use crate::session::{
    App, VRATE, Ws, advance_by, elapsed, end, go, ok_call, open_show, rename, request,
    spawn_virtual_with, three_cue_show,
};
use crate::show::id;

/// An engine with a show open, an app connection and a window onto the show.
struct Computer {
    engine: Engine,
    _dirs: [tempfile::TempDir; 2],
    port: u16,
    token: String,
    app: App,
    window: Ws,
    next: u64,
}

impl Computer {
    async fn start(name: &str) -> Self {
        let more = ["--collaboration", name, "--collaboration-port", "0"];
        let (engine, support, port, token) = spawn_virtual_with("stepped", &more);
        let shows = tempfile::tempdir().unwrap();
        let (mut app, _) = App::connect_to(port, &token).await;
        let doc = open_show(&mut app, 1, &three_cue_show(shows.path())).await;
        let (window, _) = Ws::connect_to(port, &token, doc).await;
        let mut me = Self {
            engine,
            _dirs: [support, shows],
            port,
            token,
            app,
            window,
            next: 1,
        };
        me.advance(0).await;
        me
    }

    async fn ask(&mut self, request_: Request) -> Outcome {
        self.next += 1;
        let id = self.next;
        self.app.call(id, request(RequestId(id), request_)).await
    }

    async fn advance(&mut self, frames: u64) {
        let done = self.ask(Request::Advance { frames }).await;
        assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
    }

    /// Shares its show: the port and the code to join with.
    async fn share(&mut self) -> (u16, CollabCode) {
        ok_call(&mut self.window, |id| {
            request(id, Request::SetSharing { on: true })
        })
        .await;
        let code = loop {
            if let ServerMessage::Collaboration { state } = self.window.next().await
                && let Some(code) = state.code
            {
                break code.code;
            }
        };
        let port = |m: &ServerMessage| match m {
            ServerMessage::Log { message, .. } => {
                let (_, port) = message.split_once("can join on port ")?;
                port.parse().ok()
            }
            _ => None,
        };
        let port = loop {
            if let Some(port) = self.app.seen.iter().find_map(port) {
                break port;
            }
            self.app.next().await;
        };
        (port, code)
    }

    /// The computers that may join, once one has.
    async fn guest(&mut self) -> GuestEntry {
        loop {
            if let ServerMessage::Collaboration { state } = self.window.next().await
                && let [guest] = state.guests.as_slice()
            {
                return guest.clone();
            }
        }
    }

    async fn joins(&mut self, port: u16, code: CollabCode) -> Outcome {
        self.ask(Request::JoinShow {
            address: format!("127.0.0.1:{port}"),
            code: Some(code),
            workspace: None,
        })
        .await
    }

    async fn list(&mut self) -> Vec<WorkspaceInfo> {
        self.ask(Request::Snapshot).await;
        let lists = self.app.seen.iter().rev();
        let list = lists.filter_map(|m| match m {
            ServerMessage::Workspaces { workspaces } => Some(workspaces.clone()),
            _ => None,
        });
        list.into_iter().next().unwrap()
    }
}

/// Two computers, the second joined to the first's show with every right: its window.
async fn two() -> (Computer, Computer, Ws, DocId) {
    let (mut booth, mut laptop) = tokio::join!(Computer::start("Booth"), Computer::start("Laptop"));
    let (port, code) = booth.share().await;
    let wrong = CollabCode::parse("0000000000").unwrap();
    assert_eq!(
        refused(laptop.joins(port, wrong).await),
        ErrorCode::WrongCode
    );
    let doc = match laptop.joins(port, code).await {
        Outcome::Ok(ok) => match ok.data {
            Some(ResultData::Opened { doc }) => doc,
            other => panic!("{other:?}"),
        },
        Outcome::Error(e) => panic!("{e:?}"),
    };
    let (mut remote, _) = Ws::connect_to(laptop.port, &laptop.token, doc).await;

    // It may watch, and flag a cue.
    let state = state_when(&mut remote, |s| s.link == RemoteLink::Connected).await;
    assert_eq!((state.host.as_str(), state.rights.edit), ("Booth", false));
    assert_eq!(
        refused(remote.command(rename(3, "x")).await),
        ErrorCode::NeedsEdit
    );
    let flag = Command::SetCueProperty {
        id: id(3),
        property: CueProperty::Flagged { value: true },
    };
    assert!(matches!(remote.command(flag).await, Outcome::Ok(_)));
    let key = booth.guest().await.key;
    let rights = CollabRights::ALL;
    let given = booth.ask(Request::SetGuestRights { key, rights }).await;
    assert!(matches!(given, Outcome::Ok(_)), "{given:?}");
    state_when(&mut remote, |s| s.rights == rights).await;
    (booth, laptop, remote, doc)
}

async fn state_when(ws: &mut Ws, is: impl Fn(&RemoteShowState) -> bool) -> RemoteShowState {
    loop {
        if let ServerMessage::RemoteShow { state } = ws.next().await
            && is(&state)
        {
            return *state;
        }
    }
}

fn refused(outcome: Outcome) -> ErrorCode {
    match outcome {
        Outcome::Error(e) => e.code,
        Outcome::Ok(ok) => panic!("{ok:?}"),
    }
}

/// The show as a window has it now.
async fn whole(ws: &mut Ws) -> Snapshot {
    let from = ws.seen.len();
    ok_call(ws, |id| request(id, Request::Snapshot)).await;
    let mut snapshots = ws.seen.iter().skip(from).filter_map(|m| match m {
        ServerMessage::Snapshot { snapshot } => Some((**snapshot).clone()),
        _ => None,
    });
    snapshots.next_back().unwrap()
}

/// Nothing the engine logs of a joined show is a warning, and the app was not taken for gone.
fn quiet(computer: &Computer) {
    for m in &computer.app.seen {
        if let ServerMessage::Log { level, message } = m {
            assert_eq!(*level, LogLevel::Info, "{message}");
        }
    }
}

/// A show on another computer opens here as one more workspace: watched, edited with an undo of
/// its own and run from here, while it plays there, and what is here plays on untouched. Esc in a
/// window is for the shows of that window's computer. When the show computer is gone, the show
/// stands still on view, what is asked of it is refused, and the show here still plays.
#[tokio::test]
async fn a_show_on_another_computer_is_worked_on_from_here() {
    let (mut booth, mut laptop, mut remote, doc) = two().await;
    let hosts: Vec<_> = laptop.list().await.into_iter().map(|w| w.host).collect();
    assert_eq!(hosts, [None, Some("Booth".into())]);

    // An edit and its undo, told on both, and never the other person's.
    ok_call(&mut booth.window, |id| ClientMessage::Command {
        id,
        command: Box::new(rename(2, "there")),
        coalesce: None,
    })
    .await;
    remote.command(rename(3, "here")).await;
    ok_call(&mut remote, |id| ClientMessage::Undo { id }).await;
    let names = |s: &Snapshot| {
        let cues = s.workspace.cue_lists[0].cues.iter();
        cues.map(|c| c.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        names(&whole(&mut remote).await),
        ["cue 1", "there", "cue 3"]
    );

    // GO here runs the show there; GO in the show here runs that one.
    remote.transport(go()).await;
    laptop.window.transport(go()).await;
    booth.advance(VRATE / 10).await;
    laptop.advance(VRATE / 10).await;
    for ws in [&mut remote, &mut booth.window, &mut laptop.window] {
        let on = |c: &Ws| c.state(1) == Some(WireCueState::Running) && elapsed(c, 1).is_some();
        ws.wait("cue 1 running", on).await;
    }

    // Esc in its window, though it is the app-scope panic, stops that show and nothing here.
    ok_call(&mut remote, |id| ClientMessage::Panic { id }).await;
    booth.advance(VRATE / 5).await;
    remote.wait("silence there", |c| c.state(1).is_none()).await;
    laptop.advance(VRATE / 10).await;
    ok_call(&mut laptop.window, advance_by(0)).await;
    assert_eq!(laptop.window.state(1), Some(WireCueState::Running));
    // Esc in a window of the show here does the opposite.
    remote.transport(go()).await;
    ok_call(&mut laptop.window, |id| ClientMessage::Panic { id }).await;
    laptop.advance(VRATE / 5).await;
    booth.advance(VRATE / 5).await;
    (laptop.window)
        .wait("silence here", |c| c.state(1).is_none())
        .await;
    remote
        .wait("cue 2 running there", |c| {
            c.state(2) == Some(WireCueState::Running)
        })
        .await;

    // The copy here is the show there, as a guest may see it.
    let there = Box::new(whole(&mut booth.window).await);
    let Some(ServerMessage::Snapshot { snapshot: there }) =
        guest_message(ServerMessage::Snapshot { snapshot: there })
    else {
        panic!("withheld");
    };
    let mut same = whole(&mut remote).await;
    (same.revision, same.runtime_seq) = (there.revision, there.runtime_seq);
    same.document = there.document.clone();
    same.media_durations.sort_by_key(|d| d.cue);
    assert_eq!(same, *there);

    // The show computer is gone, without a word.
    drop(booth);
    let down = state_when(&mut remote, |s| s.link == RemoteLink::Retrying).await;
    assert!(down.rights.view && !down.rights.edit && !down.rights.control);
    let asked = remote.call(|id| ClientMessage::Transport { id, action: go() });
    assert_eq!(refused(asked.await), ErrorCode::HostUnreachable);
    let (_second, seen) = Ws::connect_to(laptop.port, &laptop.token, doc).await;
    assert_eq!(names(&seen), ["cue 1", "there", "cue 3"]);
    laptop.window.transport(go()).await;
    laptop.advance(VRATE / 10).await;
    (laptop.window)
        .wait("cue 2 running here", |c| {
            c.state(2) == Some(WireCueState::Running)
        })
        .await;

    // It is left, and it can be found again.
    let close = ClientMessage::Close {
        id: RequestId(900),
        doc: Some(doc),
        discard_changes: false,
    };
    let left = laptop.app.call(900, close).await;
    assert!(matches!(left, Outcome::Ok(_)), "{left:?}");
    while !matches!(remote.next().await, ServerMessage::Closed { doc: closed } if closed == doc) {}
    assert_eq!(laptop.list().await.len(), 1);
    match laptop.ask(Request::ListHosts).await {
        Outcome::Ok(ok) => assert!(matches!(
            ok.data,
            Some(ResultData::Hosts { hosts }) if hosts.len() == 1 && hosts[0].name == "Booth"
        )),
        Outcome::Error(e) => panic!("{e:?}"),
    }
    quiet(&laptop);
    end(laptop.engine);
}

/// The show is closed there: the window here is told so and closes, and only that one. A shutdown
/// with a show still joined is as quick and clean as any.
#[tokio::test]
async fn closing_the_show_there_closes_its_window_here() {
    let (mut booth, mut laptop, mut remote, _) = two().await;
    // What only the show computer may do is refused; what is about this computer is answered.
    let on = true;
    let show_mode = |id| request(id, Request::SetShowMode { on });
    assert_eq!(refused(remote.call(show_mode).await), ErrorCode::HostOnly);
    ok_call(&mut remote, |id| request(id, Request::ListDevices)).await;
    remote.transport(TransportAction::StopAll).await;

    let close = |id| ClientMessage::Close {
        id,
        doc: None,
        discard_changes: true,
    };
    ok_call(&mut booth.window, close).await;
    let over = state_when(&mut remote, |s| s.link != RemoteLink::Connected).await;
    let reason = openlab_core::protocol::RemoteEnd::ShowClosed;
    assert_eq!(over.link, RemoteLink::Ended { reason });
    while !matches!(remote.next().await, ServerMessage::Closed { .. }) {}
    assert_eq!(laptop.list().await.len(), 1);
    laptop.window.transport(go()).await;
    quiet(&laptop);
    end(laptop.engine);
    end(booth.engine);
}

/// Nothing is open or answered unless the engine is started for it.
#[tokio::test]
async fn without_the_option_nothing_is_shared_or_joined() {
    let (engine, _support, port, token) = spawn_virtual_with("stepped", &[]);
    let (mut app, _) = App::connect_to(port, &token).await;
    let join = Request::JoinShow {
        address: "127.0.0.1:9".into(),
        code: CollabCode::parse("0000000000"),
        workspace: None,
    };
    for (n, asked) in [join, Request::ListHosts, Request::Collaboration]
        .into_iter()
        .enumerate()
    {
        let id = n as u64 + 1;
        let answer = app.call(id, request(RequestId(id), asked)).await;
        assert_eq!(refused(answer), ErrorCode::Unsupported);
    }
    end(engine);
}
