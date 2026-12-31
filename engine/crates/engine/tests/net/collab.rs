// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Collaboration between two real engines (NET-06): the show computer's, and one that joins its
//! show and has a show of its own open. Both on their stepped virtual device, over the loopback.
//! What no engine does (floods, hostile bytes, stalls) is in the relay's unit tests.

use futures_util::StreamExt as _;
use openlab_core::protocol::{
    ClientMessage, CollaborationState, CueProblems, DocId, ErrorCode, GuestEntry, LogLevel, OkBody,
    Outcome, RemoteLink, RemoteShowState, Request, RequestId, ResultData, RuntimeChange,
    ServerMessage, Snapshot, TransportAction, WireCueState, WireProblem, WorkspaceInfo,
};
use openlab_core::{
    CollabCode, CollabRights, Command, ContinueMode, CueKind, CueProperty, FoundShow, GroupMode,
    MediaRef, Position, SecondTrigger, ShowFileKind, guest_message,
};

use crate::common::{Cable, Engine, cable};
use crate::session::{
    App, VRATE, Ws, advance_by, elapsed, end, go, guard, ok_call, open_show, rename, request,
    spawn_virtual_with, step, three_cue_show,
};
use crate::show::{dc, id, wav};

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
        Self::start_with(name, &[]).await
    }

    async fn start_with(name: &str, options: &[&str]) -> Self {
        let mut more = vec!["--collaboration", name, "--collaboration-port", "0"];
        more.extend(options);
        let more: Vec<String> = more.into_iter().map(Into::into).collect();
        // Off this thread: another computer that starts beside this one has 5 s to say hello.
        let (engine, support, port, token) = tokio::task::spawn_blocking(move || {
            let more: Vec<&str> = more.iter().map(String::as_str).collect();
            spawn_virtual_with("stepped", &more)
        })
        .await
        .unwrap();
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
        // Asking first has a test of its own.
        self.ask(Request::SetAskFirst { on: false }).await;
        ok_call(&mut self.window, |id| {
            request(id, Request::SetSharing { on: true })
        })
        .await;
        let code = self.told(|state| state.code.clone()).await.code;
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

    /// What its Collaboration page shows.
    async fn sharing(&mut self) -> CollaborationState {
        let asked = |id| request(id, Request::Collaboration);
        match self.window.call(asked).await {
            Outcome::Ok(OkBody {
                data: Some(ResultData::Collaboration(state)),
                ..
            }) => *state,
            other => panic!("{other:?}"),
        }
    }

    /// What `find` takes from the newest news of its sharing, once there is any it takes something
    /// from. News may come before the answer to what caused it, so it may have been read already.
    async fn told<T>(&mut self, find: impl Fn(&CollaborationState) -> Option<T>) -> T {
        let state = |m: &ServerMessage| match m {
            ServerMessage::Collaboration { state } => Some(find(state)),
            _ => None,
        };
        loop {
            if let Some(Some(found)) = self.window.seen.iter().rev().find_map(state) {
                return found;
            }
            self.window.next().await;
        }
    }

    /// The computer that may join, once one has.
    async fn guest(&mut self) -> GuestEntry {
        let one = |state: &CollaborationState| match state.guests.as_slice() {
            [guest] => Some(guest.clone()),
            _ => None,
        };
        self.told(one).await
    }

    async fn joins(&mut self, port: u16, code: CollabCode) -> Outcome {
        self.ask(Request::JoinShow {
            address: format!("127.0.0.1:{port}"),
            code: Some(code),
            workspace: None,
            found: None,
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
    let (booth, laptop, remote, doc, _) = two_wired().await;
    (booth, laptop, remote, doc)
}

/// The network between them: what it does, and what it has carried.
struct Net {
    state: tokio::sync::watch::Sender<Cable>,
    carried: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    code: String,
}

/// [`two`], with the network between them in the test's hands.
async fn two_wired() -> (Computer, Computer, Ws, DocId, Net) {
    // One after the other: starting an engine holds this thread, and so would keep a connection the
    // other had begun from saying hello within the 5 s its engine gives it, on a slow computer.
    let mut booth = Computer::start("Booth").await;
    let mut laptop = Computer::start("Laptop").await;
    let (port, code) = booth.share().await;
    let (port, state, carried) = cable(port).await;
    let net = Net {
        state,
        carried,
        code: String::from(code.clone()),
    };
    let wrong = CollabCode::parse("00000000").unwrap();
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
    let given = booth
        .ask(Request::SetGuestRights {
            key,
            rights: rights.into(),
        })
        .await;
    assert!(matches!(given, Outcome::Ok(_)), "{given:?}");
    state_when(&mut remote, |s| s.rights == rights).await;
    (booth, laptop, remote, doc, net)
}

/// Works on the show of `ws`, which is shared, until more than a second has gone by for its engine:
/// the code's time runs out on the clock a GO's age is measured on.
async fn work_for_a_second(ws: &mut Ws) {
    let mut first = None;
    loop {
        let asked = |id| request(id, Request::Collaboration);
        let Outcome::Ok(ok) = ws.call(asked).await else {
            panic!("no answer")
        };
        let Some(ResultData::Collaboration(state)) = ok.data else {
            panic!("{ok:?}")
        };
        // None while the next is made. Whole seconds: two less is more than one.
        if let Some(left) = state.code.map(|code| code.expires_in)
            && left + 2 <= *first.get_or_insert(left)
        {
            return;
        }
        ok_call(ws, advance_by(0)).await;
    }
}

/// How the cues of the show are called, in order.
fn names(s: &Snapshot) -> Vec<String> {
    let cues = s.workspace.cue_lists.first().unwrap().cues.iter();
    cues.map(|c| c.name.clone()).collect()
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

fn opened(outcome: Outcome) -> DocId {
    match outcome {
        Outcome::Ok(OkBody {
            data: Some(ResultData::Opened { doc }),
            ..
        }) => doc,
        other => panic!("{other:?}"),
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

/// Fewer rights than were given can be chosen here, and the given ones again, never more. The
/// choice holds for every window of that show and whatever they ask, a stop and one half of a batch
/// too; it follows the given rights down and not up, and is kept over a lost link. A key held as it is
/// made can still be let go of.
#[tokio::test]
async fn the_rights_chosen_here_hold_for_all_that_is_asked_and_never_pass_those_given() {
    let (mut booth, mut laptop, mut remote, doc, net) = two_wired().await;
    let (mut other, _) = Ws::connect_to(laptop.port, &laptop.token, doc).await;
    let of = |edit, control| CollabRights {
        view: true,
        edit,
        control,
    };
    let choose = |rights| move |id| request(id, Request::SetRemoteRights { rights });
    let (all, edits, views) = (CollabRights::ALL, of(true, false), of(false, false));
    let key = booth.guest().await.key;
    let give = |rights: CollabRights| Request::SetGuestRights {
        key: key.clone(),
        rights: rights.into(),
    };

    // A cue that sounds while its key is held, and the key is down as the choice is made.
    for property in [
        CueProperty::SecondTrigger {
            value: SecondTrigger::HardStop,
        },
        CueProperty::SecondTriggerOnRelease { value: true },
    ] {
        remote
            .command(Command::SetCueProperty {
                id: id(1),
                property,
            })
            .await;
    }
    let start = |n| TransportAction::Start {
        cue: id(n),
        audition: false,
    };
    remote.transport(start(1)).await;
    booth.advance(VRATE / 10).await;
    let playing = |c: &Ws, n| c.state(n) == Some(WireCueState::Running);
    booth.window.wait("cue 1", |c| playing(c, 1)).await;

    ok_call(&mut remote, choose(edits)).await;
    let lowered = state_when(&mut other, |s| s.allowed.is_some()).await;
    assert_eq!((lowered.rights, lowered.allowed), (edits, Some(all)));
    assert_eq!(lowered.given, None);
    let list = whole(&mut remote).await.workspace.cue_lists[0].id;
    let release = |n| TransportAction::TriggerReleased { cue: id(n) };
    for ws in [&mut remote, &mut other] {
        for action in [
            go(),
            TransportAction::PANIC,
            TransportAction::StopAll,
            TransportAction::SetPlayhead {
                list,
                cue: Some(id(3)),
            },
            TransportAction::Batch {
                actions: vec![TransportAction::HardStop { cue: id(1) }, start(2)],
            },
            release(2),
        ] {
            let asked = ws.call(|id| ClientMessage::Transport { id, action });
            assert_eq!(refused(asked.await), ErrorCode::NeedsControl);
        }
        let esc = ws.call(|id| ClientMessage::Panic { id }).await;
        assert_eq!(refused(esc), ErrorCode::NeedsControl);
    }
    remote.command(rename(3, "edited")).await;
    assert!(playing(&booth.window, 1) && booth.window.state(2).is_none());
    remote.transport(release(1)).await;
    booth.advance(VRATE / 10).await;
    (booth.window)
        .wait("cue 1 let go of", |c| c.state(1).is_none())
        .await;

    ok_call(&mut other, choose(views)).await;
    state_when(&mut remote, |s| s.rights == views).await;
    let edit = remote.command(rename(3, "x")).await;
    assert_eq!(refused(edit), ErrorCode::NeedsEdit);
    let undo = remote.call(|id| ClientMessage::Undo { id }).await;
    assert_eq!(refused(undo), ErrorCode::NeedsEdit);

    // Up again, but not above what is given by then; and that given anew is only offered.
    ok_call(&mut remote, choose(all)).await;
    state_when(&mut other, |s| s.rights == all && s.allowed.is_none()).await;
    ok_call(&mut remote, choose(edits)).await;
    state_when(&mut other, |s| s.rights == edits).await;
    assert!(matches!(booth.ask(give(views)).await, Outcome::Ok(_)));
    state_when(&mut other, |s| s.rights == views && s.allowed.is_none()).await;
    ok_call(&mut remote, choose(all)).await;
    assert!(matches!(booth.ask(give(all)).await, Outcome::Ok(_)));
    let offered = state_when(&mut other, |s| s.allowed.is_some()).await;
    assert_eq!((offered.rights, offered.allowed), (views, Some(all)));

    // The link comes back with the choice as it was.
    net.state.send_replace(Cable::Cut);
    state_when(&mut other, |s| s.link == RemoteLink::Retrying).await;
    net.state.send_replace(Cable::Plugged);
    let back = state_when(&mut other, |s| s.link == RemoteLink::Connected).await;
    assert_eq!((back.rights, back.allowed), (views, Some(all)));

    // The show of this computer has no such choice.
    let own = laptop.window.call(choose(views)).await;
    assert_eq!(refused(own), ErrorCode::BadRequest);
    quiet(&laptop);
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

/// The network stalls, drops and comes back while cues play on the show computer: nothing there
/// waits for it. What was pressed meanwhile is not made late, but a stop still stops; what was
/// asked of a link that dropped is not made up for; and each time the show is caught up with.
#[tokio::test]
async fn a_network_that_stalls_and_drops_never_touches_the_show_there() {
    let (mut booth, laptop, mut remote, doc, net) = two_wired().await;
    let (mut other, _) = Ws::connect_to(laptop.port, &laptop.token, doc).await;
    remote.transport(go()).await;
    booth.advance(VRATE / 10).await;
    let playing = |c: &Ws, n| c.state(n) == Some(WireCueState::Running);
    (booth.window).wait("cue 1", |c| playing(c, 1)).await;

    net.state.send_replace(Cable::Stalled);
    let late_go = remote.call(|id| ClientMessage::Transport { id, action: go() });
    let stop = TransportAction::HardStop { cue: id(1) };
    let late_stop = other.call(|id| ClientMessage::Transport { id, action: stop });
    let meanwhile = async {
        // Every action here is as quick as ever, and the cue plays on.
        booth.window.command(rename(3, "meanwhile")).await;
        booth.advance(VRATE / 10).await;
        work_for_a_second(&mut booth.window).await;
        assert!(playing(&booth.window, 1) && booth.window.state(2).is_none());
        net.state.send_replace(Cable::Plugged);
    };
    let (go_, stop, ()) = tokio::join!(late_go, late_stop, meanwhile);
    assert_eq!(refused(go_), ErrorCode::TooLate);
    assert!(matches!(stop, Outcome::Ok(_)), "{stop:?}");
    booth.advance(VRATE / 10).await;
    (booth.window)
        .wait("cue 1 stopped", |c| c.state(1).is_none())
        .await;
    assert!(booth.window.state(2).is_none(), "the late GO");
    assert_eq!(names(&whole(&mut remote).await)[2], "meanwhile");

    // It drops with a GO on its way: that is not known to be made, and it is made once or never.
    remote.transport(go()).await;
    booth.advance(VRATE / 10).await;
    (booth.window).wait("cue 2", |c| playing(c, 2)).await;
    net.state.send_replace(Cable::Stalled);
    let lost = remote.call(|id| ClientMessage::Transport { id, action: go() });
    let cut = async {
        ok_call(&mut other, |id| request(id, Request::Snapshot)).await;
        booth.window.command(rename(3, "cut")).await;
        net.state.send_replace(Cable::Cut);
    };
    let (lost, ()) = tokio::join!(lost, cut);
    assert!(
        [ErrorCode::OutcomeUnknown, ErrorCode::HostUnreachable].contains(&refused(lost)),
        "it was not answered"
    );
    state_when(&mut other, |s| s.link == RemoteLink::Retrying).await;
    let edit = other.command(rename(1, "never")).await;
    assert_eq!(refused(edit), ErrorCode::HostUnreachable);
    booth.advance(VRATE / 10).await;
    assert!(playing(&booth.window, 2));
    net.state.send_replace(Cable::Plugged);
    state_when(&mut other, |s| s.link == RemoteLink::Connected).await;
    assert_eq!(names(&whole(&mut other).await), ["cue 1", "cue 2", "cut"]);

    // Somebody on the network sends what it carried again: the link ends, and is made anew.
    let from = other.seen.len();
    net.state.send_replace(Cable::Repeats);
    let again = other.command(rename(3, "once")).await;
    if let Outcome::Error(e) = &again {
        assert_eq!(e.code, ErrorCode::OutcomeUnknown);
    }
    // It may have been told so before the answer.
    let dropped = |c: &Ws| {
        c.seen[from..].iter().any(|m| {
            matches!(m, ServerMessage::RemoteShow { state } if state.link == RemoteLink::Retrying)
        })
    };
    other.wait("the link dropped", dropped).await;
    state_when(&mut other, |s| s.link == RemoteLink::Connected).await;
    booth.advance(VRATE / 10).await;
    assert!(playing(&booth.window, 2) && booth.window.state(3).is_none());

    // Nothing of it could be read on the way, and no code or key is in a log.
    let holds = |all: &[u8], text: &str| all.windows(text.len()).any(|w| w == text.as_bytes());
    assert!(!holds(&net.carried.lock().unwrap(), "meanwhile"));
    let key = String::from(booth.guest().await.key);
    quiet(&laptop);
    for mut computer in [laptop, booth] {
        drop(computer.engine.child.stdin.take());
        let status = computer.engine.exit_status();
        assert!(status.success(), "{status}: {:?}", computer.engine.seen);
        let mut logs = computer.engine.seen.join("\n").into_bytes();
        let mut folders = vec![computer._dirs[0].path().to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e != "json" && e != "key") {
                    logs.extend(std::fs::read(&path).unwrap());
                }
            }
        }
        let named = holds(&logs, "Laptop") || holds(&logs, "Booth");
        assert!(named, "the logs were looked at");
        assert!(!holds(&logs, &net.code) && !holds(&logs, &key));
    }
}

/// Four computers work on one show at once. One stops reading, one crashes in the middle of its
/// work: the others and the show go on, the cue it started too. Then the show computer quits:
/// whoever is still there is told, and plays its own show on.
#[tokio::test]
async fn four_computers_work_on_one_show_and_two_of_them_fail() {
    step("the show computer starts and shares its show");
    let mut booth = Computer::start("Booth").await;
    let (port, mut code) = booth.share().await;
    let (near, wire, _) = cable(port).await;
    let mut all = Vec::new();
    for n in 0..4 {
        step(format!("laptop {n} starts"));
        let mut laptop = Computer::start(&format!("Laptop {n}")).await;
        let port = if n == 0 { near } else { port };
        step(format!("laptop {n} joins"));
        let doc = match laptop.joins(port, code.clone()).await {
            Outcome::Ok(ok) => match ok.data {
                Some(ResultData::Opened { doc }) => doc,
                other => panic!("{other:?}"),
            },
            Outcome::Error(e) => panic!("{e:?}"),
        };
        let (mut remote, _) = Ws::connect_to(laptop.port, &laptop.token, doc).await;
        step(format!(
            "the show computer tells of laptop {n} and has a new code"
        ));
        let state = loop {
            if let ServerMessage::Collaboration { state } = booth.window.next().await
                && state.guests.len() == n + 1
                && let Some(next) = state.code.as_ref().filter(|next| next.code != code)
            {
                code = next.code.clone();
                break state;
            }
        };
        step(format!("laptop {n} is given every right"));
        let rights = CollabRights::ALL;
        for guest in state.guests.into_iter().filter(|g| g.rights != rights) {
            let key = guest.key;
            let given = booth
                .ask(Request::SetGuestRights {
                    key,
                    rights: rights.into(),
                })
                .await;
            assert!(matches!(given, Outcome::Ok(_)), "{given:?}");
        }
        state_when(&mut remote, |s| s.rights == rights).await;
        all.push((laptop, remote));
    }

    step("all four edit at once");
    let mut work = futures_util::stream::FuturesUnordered::new();
    for (n, (_, remote)) in all.iter_mut().enumerate() {
        work.push(async move {
            for round in 0..10 {
                let named = remote.command(rename(2, &format!("{n} {round}"))).await;
                assert!(matches!(named, Outcome::Ok(_)), "{named:?}");
            }
        });
    }
    while work.next().await.is_some() {}
    drop(work);
    step("the show computer has every edit");
    let agreed = names(&whole(&mut booth.window).await);
    assert!(agreed[1].ends_with(" 9"), "{agreed:?}");
    for (n, (_, remote)) in all.iter_mut().enumerate() {
        step(format!("laptop {n} has every edit"));
        while names(&whole(remote).await) != agreed {}
    }

    step("laptop 0 stops reading, and laptop 1 crashes after its GO");
    wire.send_replace(Cable::Deaf);
    let (crashed, mut remote) = all.remove(1);
    remote.transport(go()).await;
    drop((crashed, remote));
    booth.advance(VRATE / 10).await;
    let playing = |c: &Ws, n| c.state(n) == Some(WireCueState::Running);
    (booth.window).wait("cue 1", |c| playing(c, 1)).await;
    step("laptop 2 gives a GO and edits");
    let (_, second) = &mut all[1];
    second.transport(go()).await;
    second.command(rename(3, "still here")).await;
    booth.advance(VRATE / 10).await;
    (booth.window)
        .wait("cues 1 and 2", |c| playing(c, 1) && playing(c, 2))
        .await;
    assert_eq!(names(&whole(&mut booth.window).await)[2], "still here");

    step("the show computer quits");
    end(booth.engine);
    for (n, (laptop, remote)) in all.iter_mut().enumerate().skip(1) {
        // Laptop 1 is gone.
        step(format!("laptop {} is told and plays its own show", n + 1));
        let over = state_when(remote, |s| s.link != RemoteLink::Connected).await;
        let reason = openlab_core::protocol::RemoteEnd::AccessEnded;
        assert_eq!(over.link, RemoteLink::Ended { reason });
        laptop.window.transport(go()).await;
        laptop.advance(VRATE / 10).await;
        (laptop.window).wait("its own cue", |c| playing(c, 1)).await;
        quiet(laptop);
    }
}

/// The files in the show folder are told to the other computer by name, one of them becomes a
/// cue's there and here with its waveform, and its undo takes it back. One gone since is refused.
#[tokio::test]
async fn a_file_of_the_show_folder_is_chosen_from_the_other_computer() {
    let (mut booth, _laptop, mut remote, _) = two().await;
    let folder = booth._dirs[1].path().join("act 2");
    std::fs::create_dir(&folder).unwrap();
    let tone = wav(&dc(16_000, 0.25));
    for name in ["rain.wav", "gone.wav"] {
        std::fs::copy(&tone, folder.join(name)).unwrap();
    }
    let listed = |id| {
        let kind = ShowFileKind::Audio;
        request(id, Request::ListShowFiles { kind })
    };
    let Outcome::Ok(OkBody {
        data: Some(ResultData::ShowFiles(list)),
        ..
    }) = remote.call(listed).await
    else {
        panic!("no list")
    };
    assert_eq!(list.files, ["act 2/gone.wav", "act 2/rain.wav"]);
    let media = |s: &Snapshot| {
        let cue = &s.workspace.cue_lists.first().unwrap().cues[0];
        cue.kind.media().unwrap().as_str().to_owned()
    };
    let before = media(&whole(&mut booth.window).await);
    let choose = |file: &str| Command::SetCueProperty {
        id: id(1),
        property: CueProperty::Media {
            value: Some(MediaRef::new(file)),
        },
    };
    let chosen = remote.command(choose("act 2/rain.wav")).await;
    assert!(matches!(chosen, Outcome::Ok(_)), "{chosen:?}");
    booth.advance(0).await;
    for ws in [&mut booth.window, &mut remote] {
        assert_eq!(media(&whole(ws).await), "act 2/rain.wav");
        let waves = |id| {
            let (cue, start, end, buckets) = (crate::show::id(1), 0.0, 1.0, 8);
            let asked = Request::Waveform {
                cue,
                start,
                end,
                buckets,
            };
            request(id, asked)
        };
        match ws.call(waves).await {
            Outcome::Ok(ok) => assert!(matches!(ok.data, Some(ResultData::Waveform(_)))),
            Outcome::Error(e) => panic!("{e:?}"),
        }
    }
    std::fs::remove_file(folder.join("gone.wav")).unwrap();
    let gone = remote.command(choose("act 2/gone.wav")).await;
    assert_eq!(refused(gone), ErrorCode::FileOutsideShow);
    ok_call(&mut remote, |id| ClientMessage::Undo { id }).await;
    booth.advance(0).await;
    assert_eq!(media(&whole(&mut booth.window).await), before);
}

/// Nothing is open or answered unless the engine is started for it.
#[tokio::test]
async fn without_the_option_nothing_is_shared_or_joined() {
    let (engine, _support, port, token) = spawn_virtual_with("stepped", &[]);
    let (mut app, _) = App::connect_to(port, &token).await;
    let join = Request::JoinShow {
        address: "127.0.0.1:9".into(),
        code: CollabCode::parse("00000000"),
        workspace: None,
        found: None,
    };
    for (n, asked) in [
        join,
        Request::ListHosts,
        Request::FindShows { again: false },
        Request::Collaboration,
    ]
    .into_iter()
    .enumerate()
    {
        let id = n as u64 + 1;
        let answer = app.call(id, request(RequestId(id), asked)).await;
        assert_eq!(refused(answer), ErrorCode::Unsupported);
    }
    end(engine);
}

/// Sharing on -> the show computer says what to type on another one -> typed as it stands, with
/// the code, the show opens there, and the other computer names whom it joined by the key it can
/// be forgotten by. Sharing off: nothing is left to type.
#[tokio::test]
async fn the_address_the_show_computer_shows_is_the_one_that_joins() {
    let mut booth = Computer::start("Booth").await;
    let mut laptop = Computer::start("Laptop").await;
    let (port, code) = booth.share().await;
    let address = loop {
        if let [address] = booth.sharing().await.addresses.as_slice() {
            break address.clone();
        }
    };
    assert_eq!(address, format!("127.0.0.1:{port}"));
    let join = Request::JoinShow {
        address,
        code: Some(code),
        workspace: None,
        found: None,
    };
    let doc = opened(laptop.ask(join).await);
    let (mut window, _) = Ws::connect_to(laptop.port, &laptop.token, doc).await;
    let there = loop {
        if let ServerMessage::RemoteShow { state } = window.next().await {
            break state;
        }
    };
    match laptop.ask(Request::ListHosts).await {
        Outcome::Ok(OkBody {
            data: Some(ResultData::Hosts { hosts }),
            ..
        }) => assert_eq!(hosts[0].key, there.key),
        other => panic!("{other:?}"),
    }
    ok_call(&mut booth.window, |id| {
        request(id, Request::SetSharing { on: false })
    })
    .await;
    assert_eq!(booth.sharing().await.addresses, [""; 0]);
    end(booth.engine);
    end(laptop.engine);
}

/// Two computers that hear each other's announcements, on this computer alone, and nobody else's.
async fn two_that_find() -> (Computer, Computer) {
    // A UDP port nobody has now: both engines share it.
    let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port().to_string();
    drop(free);
    let find = ["--collaboration-finder", port.as_str()];
    let booth = Computer::start_with("Booth", &find).await;
    (booth, Computer::start_with("Laptop", &find).await)
}

/// Asks what is found, as an open connect window does, until `done`.
async fn found(laptop: &mut Computer, done: impl Fn(&[FoundShow]) -> bool) -> Vec<FoundShow> {
    // By the clock: a number of answers is over in a moment on a fast computer, and says nothing
    // of how long the other one had to be heard.
    let asking = async {
        loop {
            match laptop.ask(Request::FindShows { again: false }).await {
                Outcome::Ok(ok) => match ok.data {
                    Some(ResultData::FoundShows { shows, .. }) if done(&shows) => return shows,
                    Some(ResultData::FoundShows { .. }) => {}
                    other => panic!("{other:?}"),
                },
                Outcome::Error(e) => panic!("{e:?}"),
            }
            laptop.advance(0).await;
        }
    };
    guard("finding the shows", asking).await
}

/// Flows A and D (#949, finding shows): sharing on -> the other computer lists the show by its
/// name and its computer's with nothing typed -> chosen, with the code -> it opens. Afterwards
/// its entry is known and joins with none.
#[tokio::test]
async fn a_shared_show_is_found_and_joined_with_its_code_and_later_without() {
    let (mut booth, mut laptop) = two_that_find().await;
    let (port, code) = booth.share().await;
    let shows = found(&mut laptop, |s| !s.is_empty()).await;
    let [show] = shows.as_slice() else {
        panic!("{shows:?}");
    };
    let name = booth.list().await[0].name.clone();
    assert_eq!((&show.name, show.computer.as_str()), (&name, "Booth"));
    assert_eq!(show.address, format!("127.0.0.1:{port}"));
    assert!(!show.known && !show.other_version);
    let join = |show: &FoundShow, code| Request::JoinShow {
        address: show.address.clone(),
        code,
        workspace: None,
        found: Some(show.tag.clone()),
    };
    let no_code = laptop.ask(join(show, None)).await;
    assert_eq!(refused(no_code), ErrorCode::CodeNeeded);
    let doc = opened(laptop.ask(join(show, Some(code))).await);
    let again = found(&mut laptop, |s| s.iter().any(|s| s.known)).await;
    assert_eq!(opened(laptop.ask(join(&again[0], None)).await), doc);
    end(booth.engine);
    end(laptop.engine);
}

/// The code is found though its news was read before the answer to sharing, as when the link was open
/// already for another show: no more news comes then, and a wait for it would never end.
#[tokio::test]
async fn a_code_told_before_the_answer_to_sharing_is_not_waited_for() {
    let mut booth = Computer::start("Booth").await;
    let first = booth.share().await;
    // The last news of a show shared with nobody: the address, which is looked up aside.
    let address = |state: &CollaborationState| state.addresses.first().cloned();
    booth.told(address).await;
    assert_eq!(booth.share().await, first);
    end(booth.engine);
}

/// Flow B: nothing is announced before sharing is on; sharing switched off, the show closed or
/// the engine quit, the entry goes.
#[tokio::test]
async fn an_entry_goes_when_sharing_ends_the_show_closes_or_the_engine_quits() {
    for how in ["sharing off", "closed", "quit"] {
        let (mut booth, mut laptop) = two_that_find().await;
        assert_eq!(found(&mut laptop, |_| true).await, []);
        booth.share().await;
        found(&mut laptop, |s| s.len() == 1).await;
        match how {
            "sharing off" => {
                let off = |id| request(id, Request::SetSharing { on: false });
                ok_call(&mut booth.window, off).await;
            }
            "closed" => {
                let doc = booth.list().await[0].doc;
                let close = ClientMessage::Close {
                    id: RequestId(900),
                    doc: Some(doc),
                    discard_changes: true,
                };
                let closed = booth.app.call(900, close).await;
                assert!(matches!(closed, Outcome::Ok(_)), "{closed:?}");
            }
            _ => {
                end(booth.engine);
                found(&mut laptop, |s| s.is_empty()).await;
                end(laptop.engine);
                continue;
            }
        }
        found(&mut laptop, |s| s.is_empty()).await;
        end(booth.engine);
        end(laptop.engine);
    }
}

/// Flow C: two shows on one computer are two entries, the one chosen is the one opened, and
/// ones own are not listed.
#[tokio::test]
async fn of_two_shows_on_one_computer_the_chosen_one_opens_and_ones_own_are_not_listed() {
    let (mut booth, mut laptop) = two_that_find().await;
    let other = tempfile::tempdir().unwrap();
    // Another show, so of another id.
    let text = std::fs::read_to_string(three_cue_show(other.path())).unwrap();
    let mut show: serde_json::Value = serde_json::from_str(&text).unwrap();
    show["workspace"]["id"] = uuid::Uuid::from_u128(77).to_string().into();
    let path = other.path().join("Second.openlab");
    std::fs::write(&path, show.to_string()).unwrap();
    let doc = open_show(&mut booth.app, 800, &path).await;
    let (mut second, _) = Ws::connect_to(booth.port, &booth.token, doc).await;
    ok_call(&mut second, |id| {
        request(id, Request::SetSharing { on: true })
    })
    .await;
    let (_, code) = booth.share().await;
    laptop.share().await;
    let shows = found(&mut laptop, |s| s.len() == 2).await;
    assert!(shows.iter().all(|s| s.computer == "Booth"), "{shows:?}");
    assert_ne!(shows[0].name, shows[1].name);
    let wanted = shows.iter().find(|s| s.name == "Second").unwrap();
    let join = Request::JoinShow {
        address: wanted.address.clone(),
        code: Some(code),
        workspace: None,
        found: Some(wanted.tag.clone()),
    };
    let joined = opened(laptop.ask(join).await);
    let list = laptop.list().await;
    let joined = list.iter().find(|w| w.doc == joined).unwrap();
    assert_eq!(joined.name, "Second");
    end(booth.engine);
    end(laptop.engine);
}

/// What an engine says on the app connection while its `join_show` waits to be let in.
async fn waits(laptop: &mut Computer) -> (RequestId, String) {
    loop {
        if let ServerMessage::JoinWaiting { join, host } = laptop.app.next().await {
            return (join, host);
        }
    }
}

/// A new computer's join waits, and says so, until the operator there answers: let in, it has the
/// show with the rights they gave it; given up from here, or turned away, neither computer keeps
/// anything of it.
#[tokio::test]
async fn a_new_computer_is_let_in_by_the_operator_there() {
    let (mut booth, mut laptop) = tokio::join!(Computer::start("Booth"), Computer::start("Laptop"));
    let (port, mut code) = booth.share().await;
    booth.ask(Request::SetAskFirst { on: true }).await;
    let edit = CollabRights {
        view: true,
        edit: true,
        control: false,
    };
    for answer in [None, Some(None), Some(Some(edit))] {
        let address = format!("127.0.0.1:{port}");
        laptop.next += 1;
        let join = RequestId(laptop.next);
        let request_ = Request::JoinShow {
            address,
            code: Some(code.clone()),
            workspace: None,
            found: None,
        };
        laptop.app.send(&request(join, request_)).await;
        assert_eq!(waits(&mut laptop).await, (join, "Booth".into()));
        let asking = loop {
            if let ServerMessage::Collaboration { state } = booth.window.next().await
                && let [asking] = state.asking.as_slice()
            {
                break asking.clone();
            }
        };
        assert_eq!(asking.name, "Laptop");
        match answer {
            None => {
                let given_up = laptop.ask(Request::CancelJoin { join }).await;
                assert!(matches!(given_up, Outcome::Ok(_)));
            }
            Some(rights) => {
                let key = asking.key;
                let answered = booth.ask(Request::AnswerGuest { key, rights }).await;
                assert!(matches!(answered, Outcome::Ok(_)), "{answered:?}");
            }
        }
        let outcome = laptop.app.result(join.0).await;
        if answer == Some(Some(edit)) {
            let doc = opened(outcome);
            let (mut remote, _) = Ws::connect_to(laptop.port, &laptop.token, doc).await;
            let state = state_when(&mut remote, |s| s.link == RemoteLink::Connected).await;
            assert_eq!(state.rights, edit);
            break;
        }
        let expected = match answer {
            None => ErrorCode::Cancelled,
            _ => ErrorCode::NotLetIn,
        };
        assert_eq!(refused(outcome), expected);
        // Nobody is asked any more, and there is a new code.
        code = loop {
            if let ServerMessage::Collaboration { state } = booth.window.next().await
                && state.asking.is_empty()
                && let Some(new) = state.code
                && new.code != code
            {
                assert!(state.guests.is_empty());
                break new.code;
            }
        };
        let hosts = laptop.ask(Request::ListHosts).await;
        let Outcome::Ok(OkBody { data, .. }) = hosts else {
            panic!("no list");
        };
        assert_eq!(data, Some(ResultData::Hosts { hosts: vec![] }));
    }
    quiet(&laptop);
    end(booth.engine);
    end(laptop.engine);
}

/// A cue put into a Timeline group with its continue on is marked, with the group, on both computers,
/// whoever made the edit; the group plays all its cues all the same; an undo ends the marks.
#[tokio::test]
async fn a_continue_in_a_timeline_group_is_marked_on_both_computers_and_plays() {
    let (mut booth, _laptop, mut remote, _) = two().await;
    let group = id(10);
    let list = whole(&mut remote).await.workspace.cue_lists[0].id;
    let into = |parent, index| Position {
        list,
        parent,
        index,
    };
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: Vec::new(),
    };
    let edits = [
        Command::AddCue {
            at: into(None, 0),
            cue: crate::show::cue(10, kind),
            auto_number: false,
        },
        Command::SetCueProperty {
            id: id(1),
            property: CueProperty::ContinueMode {
                value: ContinueMode::AutoFollow,
            },
        },
        Command::ReparentCue {
            id: id(2),
            to: into(Some(group), 0),
        },
    ];
    for edit in edits {
        let done = remote.command(edit).await;
        assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
    }
    let clean = whole(&mut remote).await;
    assert!(clean.problems.is_empty() && clean.group_warnings.is_empty());

    // Dragged in from the other computer: told to both, and in a snapshot of either.
    let from = [remote.seen.len(), booth.window.seen.len()];
    let drag = Command::ReparentCue {
        id: id(1),
        to: into(Some(group), 0),
    };
    let done = remote.command(drag).await;
    assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
    let marked = CueProblems {
        cue: id(1),
        problems: vec![WireProblem::ContinueInTimeline],
    };
    for (ws, from) in [&mut remote, &mut booth.window].into_iter().zip(from) {
        let told = |ws: &Ws, is: &dyn Fn(&RuntimeChange) -> bool| {
            ws.seen[from..].iter().any(|m| match m {
                ServerMessage::Runtime { changes, .. } => changes.iter().any(is),
                _ => false,
            })
        };
        ws.wait("the marks", |ws| {
            told(ws, &|c| {
                matches!(c, RuntimeChange::Problems { cue, problems }
                    if *cue == marked.cue && *problems == marked.problems)
            }) && told(ws, &|c| {
                matches!(c, RuntimeChange::GroupWarning { group: g, warning: true } if *g == group)
            })
        })
        .await;
        let now = whole(ws).await;
        assert_eq!(now.problems, std::slice::from_ref(&marked));
        assert_eq!(now.group_warnings, [group]);
    }

    // Started from there, the group and every cue in it play, the marked one too.
    remote
        .transport(TransportAction::Start {
            cue: group,
            audition: false,
        })
        .await;
    booth.advance(VRATE / 10).await;
    for ws in [&mut remote, &mut booth.window] {
        let on = |c: &Ws| [1, 2, 10].map(|n| c.state(n)) == [Some(WireCueState::Running); 3];
        ws.wait("the group plays", on).await;
        assert_eq!(ws.state(3), None);
    }

    ok_call(&mut remote, |id| ClientMessage::Undo { id }).await;
    for ws in [&mut remote, &mut booth.window] {
        // The problems are worked out after the undo is answered, late on a slow computer.
        guard("no problem to be left", async {
            loop {
                let now = whole(ws).await;
                if now.problems.is_empty() && now.group_warnings.is_empty() {
                    return;
                }
            }
        })
        .await;
    }
}
