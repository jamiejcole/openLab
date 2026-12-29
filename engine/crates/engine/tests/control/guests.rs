// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Collaboration (NET-06): what the control loop does for people at other computers. The link to
//! them is played by the test, which holds the two ends of a guest's place itself; time moves
//! only when a test says so.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use openlab_core::protocol::{
    ClientMessage, DocumentState, ErrorCode, OkBody, Outcome, RemoteEnd, Request, RequestId,
    ResultData, ServerMessage, SharedShow, TransportAction, WireCueState,
};
use openlab_core::{
    CollabKey, CollabRight, CollabRights, Command, Cue, CueKind, CueListId, CueProperty, CueState,
    GroupMode, MediaRef, Position, SecondTrigger, ShowFileKind, ShowFiles, Workspace,
    WorkspaceSetting, message_class, rights_in_force,
};
use openlab_engine::control::guests::HostLink;
use openlab_engine::control::guests::{
    GuestConfig, GuestDoor, GuestFeed, GuestLine, GuestNotice, GuestOutput, JoinAnswer,
    JoinRequest, Joining, MAX_GUESTS, files_inside,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{ControlConfig, DocId, DocSource, Inbox, reply_channel};
use openlab_engine::net::collab::{
    Admission, Broadcasts, Bye, Credential, End, Ended, FromGuest, FromHost, Hello, HostState,
    Identity, Joined, Listener, People, Stream, connect,
};

use crate::common::{Env, env};
use crate::show::*;

#[path = "guests/stills.rs"]
mod stills;

const EDIT: CollabRights = CollabRights {
    view: true,
    edit: true,
    control: false,
};
const CONTROL: CollabRights = CollabRights {
    view: true,
    edit: false,
    control: true,
};

/// A saved show, shared.
struct Rig {
    s: OfflineShow,
    door: GuestDoor,
    time: ProbeTime,
    env: Env,
}

/// The link's two ends of one guest.
struct Guest {
    line: GuestLine,
    feed: GuestFeed,
    next: u64,
}

fn key(n: u8) -> CollabKey {
    CollabKey::from_hash([n; 32])
}

fn remember(s: &mut OfflineShow, door: &GuestDoor, n: u8) -> Result<(), String> {
    let door = door.clone();
    let asks = std::thread::spawn(move || door.remember(&key(n), &format!("Desk {n}")));
    while !asks.is_finished() {
        s.wait_step();
        s.tick();
    }
    asks.join().unwrap()
}

/// In a show with other things to test, whose config has `guests`: a guest with Control joins and
/// moves the playhead to cue `n`.
pub(crate) fn a_guest_moves_the_playhead(s: &mut OfflineShow, guests: &GuestConfig, n: u128) {
    let door = GuestDoor::new(guests, s.inbox());
    let ask = |s: &mut OfflineShow, request| {
        let id = s.request_id();
        let replies = s.send(ClientMessage::Request { id, request });
        assert_eq!(code(outcome(replies.last())), Ok(()));
    };
    ask(s, Request::SetSharing { on: true });
    ask(s, Request::SetAskFirst { on: false });
    remember(s, &door, 1).unwrap();
    let mut joining = door.join(JoinRequest {
        key: key(1),
        name: "Desk 1".into(),
        address: "192.0.2.1".into(),
        workspace: None,
    });
    s.tick();
    let Ok(JoinAnswer::Joined(line, feed, _)) = joining.answer.try_recv() else {
        panic!("did not join");
    };
    let (key, rights) = (key(1), CONTROL);
    ask(
        s,
        Request::SetGuestRights {
            key,
            rights: rights.into(),
        },
    );
    let mut guest = Guest {
        line,
        feed,
        next: 0,
    };
    let action = head_to(n);
    let now = Some(door.clock().now_ms());
    assert!(guest.send(|id| ClientMessage::Transport { id, action }, now));
    s.tick();
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(n)));
}

fn rig(cues: Vec<Cue>) -> Rig {
    rig_with(cues, |c| c, |_| {})
}

fn rig_with(
    cues: Vec<Cue>,
    guests: impl FnOnce(GuestConfig) -> GuestConfig,
    tune: impl FnOnce(&mut ControlConfig),
) -> Rig {
    let ws = workspace(cues);
    let (env, time) = (env(), ProbeTime::new());
    let mut c = config(&ws);
    let guests = guests(GuestConfig::new(time.clock()));
    c.guests = Some(guests.clone());
    c.app_dirs = Some(env.dirs.clone());
    c.show_path = Some(env.show_path());
    tune(&mut c);
    let s = show_with(ws, c);
    let door = GuestDoor::new(&guests, s.inbox());
    let mut r = Rig { s, door, time, env };
    r.host(Request::SetSharing { on: true });
    // Asking first has tests of its own.
    r.host(Request::SetAskFirst { on: false });
    r
}

impl Rig {
    /// A request of the show computer's own app, which must be accepted.
    fn host(&mut self, request: Request) -> Option<ResultData> {
        let id = self.s.request_id();
        let replies = self.s.send(ClientMessage::Request { id, request });
        match outcome(replies.last()) {
            Outcome::Ok(ok) => ok.data,
            Outcome::Error(e) => panic!("{e:?}"),
        }
    }

    fn host_edit(&mut self, command: Command) {
        let id = self.s.request_id();
        let replies = self.s.send(edit(id, command));
        assert!(matches!(outcome(replies.last()), Outcome::Ok(_)));
    }

    fn host_undo(&mut self) {
        let id = self.s.request_id();
        self.s.send(ClientMessage::Undo { id });
    }

    fn ask(&mut self, n: u8, paired: bool) -> JoinAnswer {
        self.ask_for(n, paired, None)
    }

    fn ask_for(
        &mut self,
        n: u8,
        paired: bool,
        workspace: Option<openlab_core::WorkspaceId>,
    ) -> JoinAnswer {
        if paired {
            let _ = self.remember(n);
        }
        let mut joining = self.wants_in(n, workspace);
        joining
            .answer
            .try_recv()
            .expect("an answer at the next tick")
    }

    /// Asks for a show, and gives the loop a turn.
    fn wants_in(&mut self, n: u8, workspace: Option<openlab_core::WorkspaceId>) -> Joining {
        let joining = self.door.join(JoinRequest {
            key: key(n),
            name: format!("Desk {n}"),
            address: format!("192.0.2.{n}"),
            workspace,
        });
        self.s.tick();
        joining
    }

    /// A computer gave the right code: the link asks from its own thread, and waits.
    fn remember(&mut self, n: u8) -> Result<(), String> {
        remember(&mut self.s, &self.door, n)
    }

    fn join(&mut self, n: u8, rights: CollabRights) -> Guest {
        let JoinAnswer::Joined(line, feed, _) = self.ask(n, true) else {
            panic!("did not join");
        };
        self.host(Request::SetGuestRights {
            key: key(n),
            rights: rights.into(),
        });
        Guest {
            line,
            feed,
            next: 0,
        }
    }

    fn wait(&self, ms: u64) {
        self.time.advance(Duration::from_millis(ms));
    }

    /// Sends `message` now and gives the loop its turns until it is answered.
    fn answer(&mut self, guest: &mut Guest, message: ClientMessage) -> Result<(), ErrorCode> {
        code(self.outcome_of(guest, message))
    }

    fn outcome_of(&mut self, guest: &mut Guest, message: ClientMessage) -> Outcome {
        let id = message.request_id().unwrap();
        let now = self.door.clock().now_ms();
        if let Err(refused) = guest.line.send(message, Some(now)) {
            return outcome(Some(&refused));
        }
        for _ in 0..5 {
            self.s.tick();
            if let Some(answer) = guest.answer_to(id) {
                return answer;
            }
            self.wait(20);
        }
        // From another thread: what the disk says.
        for _ in 0..5000 {
            self.s.wait_step();
            self.s.tick();
            if let Some(answer) = guest.answer_to(id) {
                return answer;
            }
        }
        panic!("no answer");
    }

    /// The files of the show folder that a cue of `kind` plays, as the guest is told them.
    fn list(&mut self, guest: &mut Guest, kind: ShowFileKind) -> Result<Vec<String>, ErrorCode> {
        let message = list(kind)(guest.id());
        match self.outcome_of(guest, message) {
            Outcome::Ok(OkBody {
                data: Some(ResultData::ShowFiles(list)),
                ..
            }) => {
                assert!(!list.cut);
                Ok(list.files)
            }
            other => code(other).map(|()| panic!("no list")),
        }
    }

    fn answer_made(
        &mut self,
        guest: &mut Guest,
        make: &impl Fn(RequestId) -> ClientMessage,
    ) -> Result<(), ErrorCode> {
        let id = guest.id();
        self.answer(guest, make(id))
    }

    fn edit(&mut self, guest: &mut Guest, command: Command) -> Result<(), ErrorCode> {
        let id = guest.id();
        self.answer(guest, edit(id, command))
    }

    fn transport(&mut self, guest: &mut Guest, action: TransportAction) -> Result<(), ErrorCode> {
        let id = guest.id();
        self.answer(guest, ClientMessage::Transport { id, action })
    }

    fn undo(&mut self, guest: &mut Guest) -> Result<(), ErrorCode> {
        let id = guest.id();
        self.answer(guest, ClientMessage::Undo { id })
    }

    fn cue(&self, n: u128) -> &Cue {
        self.s.control().workspace().find_cue(id(n)).unwrap()
    }

    fn active(&self, n: u128) -> bool {
        self.s.control().engine().state(id(n)).is_active()
    }

    /// Lets a stop's fade pass, then says whether the cue still plays.
    fn sounds_on(&mut self, n: u128) -> bool {
        self.s.run(BLOCK * 4);
        self.active(n) && self.s.control().engine().state(id(n)) != CueState::Stopping
    }
}

impl Guest {
    fn id(&mut self) -> RequestId {
        self.next += 1;
        RequestId(self.next)
    }

    /// Sends without giving the loop a turn; the answer to one refused at once.
    fn send(&mut self, make: impl FnOnce(RequestId) -> ClientMessage, at: Option<u64>) -> bool {
        let id = self.id();
        self.line.send(make(id), at).is_ok()
    }

    fn outputs(&mut self) -> Vec<GuestOutput> {
        std::iter::from_fn(|| self.feed.try_next()).collect()
    }

    fn notices(&mut self) -> Vec<GuestNotice> {
        self.outputs()
            .into_iter()
            .filter_map(|o| match o {
                GuestOutput::Notice(n) => Some(n),
                GuestOutput::Message(_) => None,
            })
            .collect()
    }

    /// The results that came, in order.
    fn results(&mut self) -> Vec<Result<(), ErrorCode>> {
        (self.outputs().iter())
            .filter_map(|o| match o {
                GuestOutput::Message(m) => match &**m {
                    ServerMessage::Result { outcome, .. } => Some(code(outcome.clone())),
                    _ => None,
                },
                GuestOutput::Notice(_) => None,
            })
            .collect()
    }

    fn answer_to(&mut self, id: RequestId) -> Option<Outcome> {
        self.outputs().into_iter().find_map(|o| match o {
            GuestOutput::Message(m) => match *m {
                ServerMessage::Result { id: of, outcome } if of == id => Some(outcome),
                _ => None,
            },
            GuestOutput::Notice(_) => None,
        })
    }

    /// The last `document` it was sent of what the engine broadcast.
    fn document(&self, s: &mut OfflineShow) -> Option<DocumentState> {
        (s.take_outbound_tagged().iter())
            .filter_map(|out| self.feed.broadcast(out))
            .filter_map(|m| match m {
                ServerMessage::Document { document } => Some(document),
                _ => None,
            })
            .next_back()
    }
}

fn outcome(m: Option<&ServerMessage>) -> Outcome {
    match m {
        Some(ServerMessage::Result { outcome, .. }) => outcome.clone(),
        other => panic!("{other:?}"),
    }
}

fn code(outcome: Outcome) -> Result<(), ErrorCode> {
    match outcome {
        Outcome::Ok(_) => Ok(()),
        Outcome::Error(e) => Err(e.code),
    }
}

fn edit(id: RequestId, command: Command) -> ClientMessage {
    ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    }
}

fn set(n: u128, property: CueProperty) -> Command {
    Command::SetCueProperty {
        id: id(n),
        property,
    }
}

fn rename(n: u128, name: &str) -> Command {
    set(n, CueProperty::Name { value: name.into() })
}

fn file(n: u128, name: &str) -> Command {
    let value = Some(MediaRef::new(name));
    set(n, CueProperty::Media { value })
}

fn list(kind: ShowFileKind) -> impl Fn(RequestId) -> ClientMessage {
    move |id| ClientMessage::Request {
        id,
        request: Request::ListShowFiles { kind },
    }
}

fn memos(n: u128) -> Vec<Cue> {
    (1..=n).map(|n| cue(n, CueKind::Memo)).collect()
}

/// Waits for hours, unless it is stopped.
fn long(n: u128) -> Cue {
    cue(n, CueKind::Wait { duration: 9999.0 })
}

/// A cue that plays while its trigger is held.
fn hold(n: u128) -> Cue {
    let mut c = long(n);
    c.second_trigger = SecondTrigger::Stop;
    c.second_trigger_on_release = true;
    c
}

fn start_cue(n: u128) -> TransportAction {
    TransportAction::Start {
        cue: id(n),
        audition: false,
    }
}

fn released(n: u128) -> TransportAction {
    TransportAction::TriggerReleased { cue: id(n) }
}

fn refusal(answer: JoinAnswer) -> ErrorCode {
    match answer {
        JoinAnswer::Refused(e) => e.code,
        other => panic!("{other:?}"),
    }
}

/// A computer needs a code the first time only, may then watch, and is told what it may do as it
/// changes; the show computer's app sees who is there.
#[test]
fn a_computer_joins_with_a_code_once_and_may_watch_until_it_is_given_more() {
    let mut r = rig(memos(2));
    assert_eq!(refusal(r.ask(1, false)), ErrorCode::CodeNeeded);
    let JoinAnswer::Joined(line, feed, rights) = r.ask(1, true) else {
        panic!("did not join");
    };
    let mut g = Guest {
        line,
        feed,
        next: 0,
    };
    let new = openlab_core::GuestRights::new(openlab_core::NEW_GUEST_RIGHTS, false);
    assert_eq!(rights, new);
    r.s.tick();
    assert_eq!(g.notices(), [], "told with the answer, and not again");
    assert_eq!(r.edit(&mut g, rename(1, "x")), Err(ErrorCode::NeedsEdit));
    let flag = set(1, CueProperty::Flagged { value: true });
    assert_eq!(r.edit(&mut g, flag), Ok(()));
    r.host(Request::SetGuestRights {
        key: key(1),
        rights: EDIT.into(),
    });
    assert_eq!(
        g.notices(),
        [GuestNotice::Rights(openlab_core::GuestRights::new(
            EDIT, false
        ))]
    );
    assert_eq!(r.edit(&mut g, rename(1, "x")), Ok(()));
    let Some(ResultData::Collaboration(state)) = r.host(Request::Collaboration) else {
        panic!("no state");
    };
    assert!(state.sharing);
    assert_eq!(state.guests.len(), 1);
    assert_eq!(state.guests[0].name, "Desk 1");
    assert_eq!(state.guests[0].address.as_deref(), Some("192.0.2.1"));
    drop(g);
    r.s.tick();
    let told = (r.s.take_outbound().into_iter())
        .filter_map(|m| match m {
            ServerMessage::Collaboration { state } => Some(*state),
            _ => None,
        })
        .next_back()
        .expect("told when it left");
    assert_eq!(told.guests[0].address, None);
    assert!(matches!(r.ask(1, false), JoinAnswer::Joined(..)));
}

/// Nothing is shared until it is switched on; of several shared shows the guest is asked which.
#[test]
fn only_a_shared_show_can_be_joined() {
    let mut r = rig(memos(1));
    r.host(Request::SetSharing { on: false });
    assert!(r.remember(1).is_err());
    assert_eq!(refusal(r.ask(1, false)), ErrorCode::CodeNeeded);
    assert!(r.s.control().machine().collaboration.guests.is_empty());
    r.host(Request::SetSharing { on: true });
    let first = r.s.control().workspace().id;
    let second = r.s.open_doc(DocSource::New).unwrap();
    // The new one is not shared: there is nothing to choose, and it cannot be asked for.
    let other = r.s.control().doc(second).unwrap().workspace().id;
    assert_eq!(
        refusal(r.ask_for(1, true, Some(other))),
        ErrorCode::NoAccess
    );
    assert!(matches!(r.ask(1, false), JoinAnswer::Joined(..)));
    let id = r.s.request_id();
    let request = Request::SetSharing { on: true };
    r.s.send_doc(second, ClientMessage::Request { id, request });
    let JoinAnswer::Shows(shows) = r.ask(1, false) else {
        panic!("not asked");
    };
    let ids: BTreeSet<_> = shows.iter().map(|s| s.workspace_id).collect();
    assert_eq!(ids, BTreeSet::from([first, other]));
    let JoinAnswer::Joined(_, feed, _) = r.ask_for(1, false, Some(other)) else {
        panic!("did not join");
    };
    assert_eq!(feed.doc(), second);
}

/// A guest names files inside the show folder only, by where they really are: a link out of the
/// folder is refused, as is a file that is not there, and a group whose cue names one.
#[test]
fn an_edit_names_a_file_only_where_it_really_is_in_the_show_folder() {
    let mut r = rig(vec![audio(1, Path::new("old.wav"), 0), long(2)]);
    let mut g = r.join(1, CollabRights::ALL);
    let dir = r.env.show_dir();
    std::fs::copy(wav(&dc(400, 0.5)), dir.join("in.wav")).unwrap();
    let media = |r: &Rig, n| r.cue(n).kind.media().map(|m| m.as_str().to_owned());
    assert_eq!(r.edit(&mut g, file(1, "in.wav")), Ok(()));
    assert_eq!(media(&r, 1).as_deref(), Some("in.wav"));
    assert_eq!(
        r.edit(&mut g, file(1, "missing.wav")),
        Err(ErrorCode::FileOutsideShow)
    );
    assert_eq!(
        r.edit(&mut g, file(1, "../support/x.wav")),
        Err(ErrorCode::FileOutsideShow)
    );
    #[cfg(unix)]
    {
        std::fs::write(r.env.root.path().join("secret.wav"), b"x").unwrap();
        std::os::unix::fs::symlink("../secret.wav", dir.join("link.wav")).unwrap();
        assert_eq!(
            r.edit(&mut g, file(1, "link.wav")),
            Err(ErrorCode::FileOutsideShow)
        );
        // Nor hidden in the cues of a group, given as what another cue is.
        let value = CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::Timeline,
            children: vec![audio(9, Path::new("link.wav"), 0)],
        };
        assert_eq!(
            r.edit(&mut g, set(2, CueProperty::Kind { value })),
            Err(ErrorCode::FileOutsideShow)
        );
    }
    assert_eq!(media(&r, 1).as_deref(), Some("in.wav"));
}

/// The edit asks the same of a name as the list does: whatever a computer sends in place of what
/// it was told, nothing outside the show folder is looked at, on any system.
#[test]
fn an_edit_is_refused_every_name_that_leaves_the_show_folder() {
    let looked = Arc::new(Mutex::new(Vec::new()));
    let check = {
        let looked = Arc::clone(&looked);
        Arc::new(move |folder: &Path, files: &[MediaRef]| {
            looked.lock().unwrap().extend(files.to_vec());
            files_inside(folder, files)
        })
    };
    let cues = vec![audio(1, Path::new("old.wav"), 0)];
    let mut r = rig_with(cues, |c| c.with_check(check), |_| {});
    let mut g = r.join(1, CollabRights::ALL);
    let dir = r.env.show_dir();
    std::fs::write(r.env.root.path().join("secret.wav"), b"x").unwrap();
    let absolute = r.env.root.path().join("secret.wav");
    for name in [
        "../secret.wav",
        "in/../../secret.wav",
        "/etc/secret.wav",
        absolute.to_str().unwrap(),
        "C:/secret.wav",
        "C:secret.wav",
        r"C:\secret.wav",
        r"\\server\share\secret.wav",
        "//server/share/secret.wav",
        r"..\secret.wav",
        "old.wav:hidden",
        "old.wav::$DATA",
        "NUL",
        "COM1.wav",
        "in/con.wav",
        "secret.wav.",
    ] {
        let refused = r.edit(&mut g, file(1, name));
        assert_eq!(refused, Err(ErrorCode::FileOutsideShow), "{name}");
    }
    assert!(looked.lock().unwrap().is_empty(), "refused by name alone");
    // What only the disk knows: a folder that is a link to outside, and what is no file.
    #[cfg(unix)]
    std::os::unix::fs::symlink("..", dir.join("out")).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([dir.join("out"), r.env.root.path().to_path_buf()])
            .status();
        assert!(made.unwrap().success(), "a junction needs no rights");
    }
    std::fs::create_dir(dir.join("folder.wav")).unwrap();
    for name in ["out/secret.wav", "folder.wav"] {
        let refused = r.edit(&mut g, file(1, name));
        assert_eq!(refused, Err(ErrorCode::FileOutsideShow), "{name}");
        r.wait(100);
    }
    assert_eq!(r.list(&mut g, ShowFileKind::Audio), Ok(vec![]));
    assert_eq!(r.cue(1).kind.media().unwrap().as_str(), "old.wav");
}

/// A computer with Edit is told the files of the show folder that suit the cue, chooses one and
/// takes it back. One gone meanwhile is refused and the cue keeps what it had.
#[test]
fn a_guest_with_edit_chooses_a_file_from_the_show_folder_and_takes_it_back() {
    let mut r = rig(vec![audio(1, Path::new("old.wav"), 0)]);
    let mut g = r.join(1, CollabRights::ALL);
    let dir = r.env.show_dir();
    std::fs::create_dir_all(dir.join("act 2")).unwrap();
    let tone = wav(&dc(400, 0.5));
    for name in ["rain.wav", "act 2/thunder.wav"] {
        std::fs::copy(&tone, dir.join(name)).unwrap();
    }
    std::fs::write(dir.join("clip.mov"), b"x").unwrap();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    let files = r.list(&mut g, ShowFileKind::Audio).unwrap();
    assert_eq!(files, ["act 2/thunder.wav", "rain.wav"]);
    let clips = r.list(&mut g, ShowFileKind::Video);
    assert_eq!(clips, Ok(vec!["clip.mov".to_owned()]));
    assert_eq!(r.edit(&mut g, file(1, &files[0])), Ok(()));
    let media = |r: &Rig| r.cue(1).kind.media().unwrap().as_str().to_owned();
    assert_eq!(media(&r), "act 2/thunder.wav");
    std::fs::remove_file(dir.join("rain.wav")).unwrap();
    r.wait(100);
    assert_eq!(
        r.edit(&mut g, file(1, &files[1])),
        Err(ErrorCode::FileOutsideShow)
    );
    assert_eq!(media(&r), "act 2/thunder.wav");
    assert_eq!(r.undo(&mut g), Ok(()));
    assert_eq!(media(&r), "old.wav");
}

/// Two files whose names differ only in how an accent is stored: each choice is the file it was
/// listed for, and the cue holds that name.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_file_stored_with_a_decomposed_name_is_chosen_as_itself() {
    let mut r = rig(vec![audio(1, Path::new("old.wav"), 0)]);
    let mut g = r.join(1, CollabRights::ALL);
    let dir = r.env.show_dir();
    let tone = wav(&dc(400, 0.5));
    for name in ["Caf\u{e9}.wav", "Cafe\u{301}.wav"] {
        std::fs::copy(&tone, dir.join(name)).unwrap();
    }
    let files = r.list(&mut g, ShowFileKind::Audio).unwrap();
    assert_eq!(files, ["Cafe\u{301}.wav", "Caf\u{e9}.wav"]);
    for name in files {
        r.wait(100);
        assert_eq!(r.edit(&mut g, file(1, &name)), Ok(()));
        assert_eq!(r.cue(1).kind.media().unwrap().as_str(), name);
    }
}

/// A list needs what the choice needs, when it is asked for and when it is there, and a show with
/// a folder. The show computer's own app has no use for it.
#[test]
fn a_list_of_files_is_given_only_to_who_may_choose_one() {
    let gate = Arc::new(Mutex::new(()));
    let listing = {
        let gate = Arc::clone(&gate);
        Arc::new(move |_: &Path, _: ShowFileKind, _: &AtomicBool| {
            drop(gate.lock().unwrap());
            let files = vec!["a.wav".to_owned(), "../b.wav".to_owned()];
            Some(ShowFiles { files, cut: false })
        })
    };
    let mut r = rig_with(memos(1), |c| c.with_list(listing), |_| {});
    let mut g = r.join(1, CONTROL);
    let audio = ShowFileKind::Audio;
    assert_eq!(r.list(&mut g, audio), Err(ErrorCode::NeedsEdit));
    let give = |r: &mut Rig, rights| {
        r.host(Request::SetGuestRights {
            key: key(1),
            rights: CollabRights::into(rights),
        });
    };
    give(&mut r, EDIT);
    // Whatever a search finds, no name from outside the folder is sent.
    assert_eq!(r.list(&mut g, audio), Ok(vec!["a.wav".to_owned()]));
    r.host(Request::SetShowMode { on: true });
    assert_eq!(r.list(&mut g, audio), Err(ErrorCode::ShowModeViewOnly));
    r.host(Request::SetShowMode { on: false });

    // The right goes while the disk is being read.
    let held = gate.lock().unwrap();
    r.wait(100);
    assert!(g.send(list(audio), Some(r.door.clock().now_ms())));
    r.s.tick();
    give(&mut r, CONTROL);
    drop(held);
    let mut results = Vec::new();
    for _ in 0..5000 {
        r.s.wait_step();
        r.s.tick();
        results.extend(g.results());
        if !results.is_empty() {
            break;
        }
    }
    assert_eq!(results, [Err(ErrorCode::NeedsEdit)]);

    let id = r.s.request_id();
    let own = r.s.send(list(audio)(id));
    assert_eq!(code(outcome(own.last())), Err(ErrorCode::Unsupported));

    let mut r = rig_with(memos(1), |c| c, |c| c.show_path = None);
    let mut g = r.join(1, CollabRights::ALL);
    assert_eq!(r.list(&mut g, audio), Err(ErrorCode::CommandRefused));
}

/// A folder that does not answer holds nothing up: a GO is made at once, the same computer's edit
/// too, a second list is refused while the first is out, and the first ends by itself. The search
/// is told when nobody waits for it any more.
#[test]
fn a_show_folder_that_does_not_answer_holds_up_nothing() {
    let gate = Arc::new(Mutex::new(()));
    let ended = Arc::new(AtomicBool::new(false));
    let held = gate.lock().unwrap();
    let listing = {
        let (gate, ended) = (Arc::clone(&gate), Arc::clone(&ended));
        Arc::new(move |_: &Path, _: ShowFileKind, stop: &AtomicBool| {
            drop(gate.lock().unwrap());
            ended.store(stop.load(Ordering::Acquire), Ordering::Release);
            Some(ShowFiles::default())
        })
    };
    let mut r = rig_with(vec![long(1), long(2)], |c| c.with_list(listing), |_| {});
    let mut g = r.join(1, CollabRights::ALL);
    let now = Some(r.door.clock().now_ms());
    assert!(g.send(list(ShowFileKind::Audio), now));
    r.s.tick();
    assert_eq!(
        r.list(&mut g, ShowFileKind::Audio),
        Err(ErrorCode::CommandRefused),
        "one at a time"
    );
    go(&mut r.s);
    assert!(r.active(1), "started in the same turn");
    r.wait(100);
    assert_eq!(r.edit(&mut g, rename(2, "meanwhile")), Ok(()));
    assert_eq!(r.transport(&mut g, start_cue(2)), Ok(()));
    assert!(g.results().is_empty());
    r.wait(10_000);
    r.s.tick();
    assert_eq!(g.results(), [Err(ErrorCode::Io)]);
    drop(held);
    for _ in 0..5000 {
        if ended.load(Ordering::Acquire) {
            break;
        }
        r.s.wait_step();
    }
    assert!(ended.load(Ordering::Acquire));
}

/// The check of a file that hangs holds up that guest's edits only: the show, the other guest
/// and the guest's own stop go on, and the edit fails when the disk does not answer in time. An
/// answer that comes when the guest may not edit any more changes nothing.
#[test]
fn a_disk_that_does_not_answer_holds_up_one_guests_edits_and_nothing_else() {
    let gate = Arc::new(Mutex::new(()));
    let held = gate.lock().unwrap();
    let check = {
        let gate = Arc::clone(&gate);
        Arc::new(move |_: &Path, _: &[MediaRef]| {
            drop(gate.lock().unwrap());
            true
        })
    };
    let cues = vec![audio(1, Path::new("old.wav"), 0), long(2), long(3)];
    let mut r = rig_with(cues, |c| c.with_check(check), |_| {});
    let mut a = r.join(1, CollabRights::ALL);
    let mut b = r.join(2, EDIT);
    let now = Some(r.door.clock().now_ms());
    assert!(a.send(|id| edit(id, file(1, "new.wav")), now));
    assert!(a.send(|id| edit(id, rename(1, "after")), now));
    r.s.tick();
    r.wait(100);
    assert_eq!(r.edit(&mut b, rename(2, "b")), Ok(()));
    start(&mut r.s, 2);
    let stop = TransportAction::Stop {
        cue: id(2),
        fade_out: None,
    };
    let id_ = a.id();
    let stop = ClientMessage::Transport {
        id: id_,
        action: stop,
    };
    a.line.send(stop, None).unwrap();
    r.s.tick();
    assert_eq!(a.results(), [Ok(())], "the stop alone is answered");
    assert!(!r.sounds_on(2));
    assert_eq!(r.cue(1).name, "cue 1", "in the order it was sent");
    r.wait(10_000);
    r.s.tick();
    r.wait(100);
    r.s.tick();
    assert_eq!(a.results(), [Err(ErrorCode::Io), Ok(())]);
    assert_eq!(r.cue(1).name, "after");

    // Asked again; the right goes before the disk answers.
    let now = Some(r.door.clock().now_ms());
    assert!(a.send(|id| edit(id, file(1, "new.wav")), now));
    r.wait(100);
    r.s.tick();
    r.host(Request::SetGuestRights {
        key: key(1),
        rights: CONTROL.into(),
    });
    drop(held);
    let mut results = Vec::new();
    for _ in 0..5000 {
        r.s.wait_step();
        r.s.tick();
        results.extend(a.results());
        if !results.is_empty() {
            break;
        }
    }
    assert_eq!(results, [Err(ErrorCode::NeedsEdit)]);
    assert_eq!(r.cue(1).kind.media().unwrap().as_str(), "old.wav");
}

/// Network input off is OSC's alone: a guest and the show computer's operator press GO and panic as
/// ever. The guest is told that input is off, and cannot switch it.
#[test]
fn guests_and_the_app_work_with_input_off() {
    let clock = openlab_engine::control::ManualClock::new(1_700_000_000_000);
    let status = |c: &mut ControlConfig| {
        c.clock = clock.clock();
        c.status = Some(openlab_engine::diag::StatusConfig::default());
    };
    let mut r = rig_with(vec![long(1), long(2)], |guests| guests, status);
    let mut g = r.join(1, CONTROL);
    let off = |disabled| Request::SetNetworkInputOverrides {
        external_disabled: disabled,
        local_disabled: disabled,
    };
    let told = |r: &mut Rig, g: &Guest| {
        clock.advance(300);
        r.s.tick();
        (r.s.take_outbound_tagged().iter())
            .filter_map(|out| g.feed.broadcast(out))
            .filter_map(|m| match m {
                ServerMessage::Status { status } => Some((
                    status.network_external_input_disabled,
                    status.network_local_input_disabled,
                )),
                _ => None,
            })
            .next_back()
    };
    r.host(off(true));
    assert_eq!(told(&mut r, &g), Some((true, true)));
    let go = || TransportAction::Go {
        list: list_id(),
        audition: false,
    };
    assert_eq!(r.transport(&mut g, go()), Ok(()));
    assert!(r.active(1) && !r.active(2), "the guest's GO");
    let id = r.s.request_id();
    let action = go();
    let replies = r.s.send(ClientMessage::Transport { id, action });
    assert!(matches!(outcome(replies.last()), Outcome::Ok(_)));
    assert!(r.active(2), "the operator's GO");
    // The second cuts what the first fades.
    assert_eq!(r.transport(&mut g, TransportAction::PANIC), Ok(()));
    let id = r.s.request_id();
    let action = TransportAction::PANIC;
    r.s.send(ClientMessage::Transport { id, action });
    r.s.tick();
    assert!(!r.active(1) && !r.active(2));
    let id = g.id();
    let request = off(false);
    let answer = r.answer(&mut g, ClientMessage::Request { id, request });
    assert_eq!(answer, Err(ErrorCode::HostOnly));
    assert_eq!(r.s.control().network_input_disabled(), (true, true));
}

/// What a guest may do is read when its message is acted on: a message already waiting when
/// Show Mode comes on, or a right goes, is refused.
#[test]
fn rights_and_show_mode_count_when_a_message_is_acted_on() {
    let mut r = rig(vec![long(1)]);
    let mut g = r.join(1, CollabRights::ALL);
    let now = Some(r.door.clock().now_ms());
    let go = |id| ClientMessage::Transport {
        id,
        action: start_cue(1),
    };
    assert!(g.send(|id| edit(id, rename(1, "late")), now));
    assert!(g.send(go, now));
    r.host(Request::SetShowMode { on: true });
    r.s.tick();
    assert_eq!(g.results(), [Err(ErrorCode::ShowModeViewOnly); 2]);
    r.host(Request::SetShowMode { on: false });
    r.s.tick();
    assert!(g.send(go, now));
    r.host(Request::SetGuestRights {
        key: key(1),
        rights: EDIT.into(),
    });
    r.s.tick();
    assert_eq!(g.results(), [Err(ErrorCode::NeedsControl)]);
    assert!(!r.active(1));
    assert_eq!(r.cue(1).name, "cue 1");
}

/// A start the network, or a busy show computer, held up for over a second does nothing; nor does
/// one whose age is not known. A stop does its work whenever it comes.
#[test]
fn a_late_start_is_refused_and_a_late_stop_is_not() {
    let mut r = rig(vec![long(1)]);
    let mut g = r.join(1, CONTROL);
    let start_it = |id| ClientMessage::Transport {
        id,
        action: start_cue(1),
    };
    let sent = r.door.clock().now_ms();
    // In time on arrival, too old when its turn comes.
    r.wait(900);
    assert!(g.send(start_it, Some(sent)));
    r.wait(101);
    r.s.tick();
    assert!(g.send(start_it, None));
    let future = r.door.clock().now_ms() + 1;
    assert!(g.send(start_it, Some(future)));
    r.s.tick();
    assert_eq!(g.results(), [Err(ErrorCode::TooLate); 3]);
    assert!(!r.active(1));
    let sent = r.door.clock().now_ms();
    r.wait(1000);
    assert!(g.send(start_it, Some(sent)));
    r.s.tick();
    assert_eq!(g.results(), [Ok(())]);
    assert!(r.active(1));
    let panic = |id| ClientMessage::Transport {
        id,
        action: TransportAction::PANIC,
    };
    r.wait(60_000);
    assert!(g.send(panic, Some(sent)));
    r.s.tick();
    assert_eq!(g.results(), [Ok(())]);
    assert!(!r.sounds_on(1));
}

/// A cue a guest plays by holding its trigger stops when the guest lets go, late and in Show
/// Mode too, and nobody else's letting go does more than they may.
#[test]
fn a_held_cue_stops_as_its_guest_lets_go_whatever_changed_since() {
    let mut r = rig(vec![hold(1), hold(2)]);
    let mut g = r.join(1, CONTROL);
    let mut other = r.join(2, CollabRights::ALL);
    assert_eq!(r.transport(&mut g, start_cue(1)), Ok(()));
    start(&mut r.s, 2);
    r.host(Request::SetShowMode { on: true });
    r.wait(5000);
    // Not theirs to let go of.
    assert_eq!(
        r.transport(&mut other, released(1)),
        Err(ErrorCode::ShowModeViewOnly)
    );
    assert_eq!(
        r.transport(&mut g, released(2)),
        Err(ErrorCode::ShowModeViewOnly)
    );
    assert!(r.active(1) && r.active(2));
    let release = |id| ClientMessage::Transport {
        id,
        action: released(1),
    };
    assert!(g.send(release, Some(0)));
    r.s.tick();
    assert_eq!(g.results(), [Ok(())]);
    assert!(!r.sounds_on(1));
}

/// The show's main list of cues 1 and 2 and a second of 11 and 12, with triggers of its own.
fn two_lists() -> Rig {
    let mut r = rig(vec![long(1), long(2)]);
    let list = second();
    let id = r.s.request_id();
    let commands = vec![
        Command::AddCueList {
            index: 1,
            id: list,
            name: "Effects".into(),
        },
        Command::Paste {
            at: Position {
                list,
                parent: None,
                index: 0,
            },
            cues: vec![long(11), long(12)],
        },
        list_set(CueProperty::SecondTrigger {
            value: SecondTrigger::Stop,
        }),
        list_set(CueProperty::SecondTriggerOnRelease { value: true }),
    ];
    let replies = r.s.send(edit(id, Command::Transaction { commands }));
    assert!(matches!(outcome(replies.last()), Outcome::Ok(_)));
    r
}

fn second() -> CueListId {
    CueListId(uuid::Uuid::from_u128(951))
}

fn list_set(property: CueProperty) -> Command {
    Command::SetCueListProperty {
        id: second(),
        property,
    }
}

/// A guest's panic has its turn among the messages of others: it stops what the OSC starts before it
/// started, and nothing plays after it but what was sent after it.
#[test]
fn a_guests_panic_stops_what_the_osc_starts_before_it_started() {
    use openlab_engine::control::{
        Backend, Control, Inbox, OUTBOUND_CAPACITY, outbound_channel, reply_channel, runner,
    };
    const STARTS: u128 = 400;
    let ws = workspace((1..=STARTS + 1).map(long).collect());
    let (env, time) = (env(), ProbeTime::new());
    let mut c = config(&ws);
    let guests = GuestConfig::new(time.clock());
    c.guests = Some(guests.clone());
    c.app_dirs = Some(env.dirs.clone());
    c.show_path = Some(env.show_path());
    c.machine.admit_guest(key(1), "Desk 1").unwrap();
    c.machine.set_guest_rights(&key(1), CONTROL).unwrap();
    let (ctl, _mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let (inbox_tx, inbox) = crossbeam_channel::unbounded();
    let (out_tx, _out) = outbound_channel(OUTBOUND_CAPACITY);
    let control = Control::new(ws, ctl, Backend::Offline, c, inbox_tx.clone(), out_tx).unwrap();
    let doc = control.doc_ids()[0];
    let (reply, _replies) = reply_channel();
    let sharing = Request::SetSharing { on: true };
    inbox_tx
        .send(Inbox::Conn {
            doc: Some(doc),
            message: ClientMessage::Request {
                id: RequestId(1),
                request: sharing,
            },
            timing: None,
            reply: reply.clone(),
        })
        .unwrap();
    let osc = |n: u128| Inbox::Osc {
        input: openlab_engine::osc::OverrideSwitch::NetworkExternalInput,
        judged: None,
        doc,
        message: ClientMessage::Transport {
            id: RequestId(n as u64),
            action: start_cue(n),
        },
        reply: reply.clone(),
    };
    let door = GuestDoor::new(&guests, inbox_tx.clone());
    let (mut asked, mut guest, mut panicked) = (None, None, 0);
    let mut ms = 0;
    let clock = || {
        ms += 1;
        Duration::from_millis(ms)
    };
    let mut ticks = 0;
    let mut playing = Vec::new();
    runner::run_clocked(control, &inbox, clock, |c, _| {
        ticks += 1;
        assert!(ticks < 5000, "nothing came of it");
        let runs = |n: &u128| c.engine().state(id(*n)).is_active();
        let Some(Guest { line, .. }) = &guest else {
            let asked = asked.get_or_insert_with(|| {
                door.join(JoinRequest {
                    key: key(1),
                    name: "Desk 1".into(),
                    address: "192.0.2.1".into(),
                    workspace: None,
                })
            });
            if let Ok(JoinAnswer::Joined(line, feed, _)) = asked.answer.try_recv() {
                let next = 0;
                guest = Some(Guest { line, feed, next });
                (1..=STARTS).for_each(|n| inbox_tx.send(osc(n)).unwrap());
            }
            return;
        };
        if panicked == 0 && (1..=STARTS).any(|n| runs(&n)) {
            // Twice, which cuts.
            for n in 1..=2 {
                let (id, action) = (RequestId(n), TransportAction::PANIC);
                assert!(
                    line.send(ClientMessage::Transport { id, action }, None)
                        .is_ok()
                );
            }
            panicked = ticks;
        } else if panicked > 0 && ticks == panicked + 5 {
            inbox_tx.send(osc(STARTS + 1)).unwrap();
        } else if panicked > 0 && ticks > panicked + 200 {
            playing = (1..=STARTS + 1).filter(runs).collect();
            inbox_tx.send(Inbox::Shutdown).unwrap();
        }
    });
    assert_eq!(playing, [STARTS + 1]);
}

/// A guest with Control auditions, which takes GO away from the operator no more than its GO in the
/// show does; whether the app's GO auditions is the operator's own switch, which the guest is told.
#[test]
fn a_guest_auditions_and_moves_neither_the_active_list_nor_always_audition() {
    let mut r = two_lists();
    let mut g = r.join(1, CONTROL);
    let main = r.s.control().workspace().cue_lists[0].id;
    let (list, audition) = (second(), true);
    let go = TransportAction::Go { list, audition };
    assert_eq!(r.transport(&mut g, go), Ok(()));
    let engine = r.s.control().engine();
    assert!(engine.is_auditioning(id(11)) && !engine.state(id(11)).is_active());
    assert_eq!(engine.playhead(list), Some(id(12)));
    let snapshot = r.s.control().doc(DocId(0)).unwrap().snapshot();
    assert_eq!(snapshot.active_list, Some(main));
    let told = openlab_core::guest_message(ServerMessage::Snapshot {
        snapshot: Box::new(snapshot),
    });
    let Some(ServerMessage::Snapshot { snapshot }) = told else {
        panic!("{told:?}");
    };
    assert_eq!(snapshot.auditioning, [id(11)]);
    for request in [
        Request::SetAlwaysAudition { on: true },
        Request::SetAuditionWindows {
            open: true,
            every: false,
        },
    ] {
        let id = RequestId(1);
        let message = ClientMessage::Request { id, request };
        let class = openlab_core::message_class(&message, r.s.control().workspace());
        assert_eq!(class, openlab_core::GuestClass::HostOnly);
    }
}

/// A guest starts a list as its trigger does and lets it go; that and its own GO on it leave the
/// list the operator, a console and MIDI are on as it was, which only a move made here changes.
#[test]
fn a_guest_starts_and_lets_go_of_a_list_and_never_takes_go_away_from_the_operator() {
    let mut r = two_lists();
    let mut g = r.join(1, CONTROL);
    let main = r.s.control().workspace().cue_lists[0].id;
    let list = second();
    let active = |r: &Rig| r.s.control().doc(DocId(0)).unwrap().snapshot().active_list;
    let press = TransportAction::StartList { list };
    let release = TransportAction::ListTriggerReleased { list };
    assert_eq!(r.transport(&mut g, press.clone()), Ok(()));
    assert!(r.active(11) && !r.active(1));
    r.s.take_outbound();
    assert_eq!(r.transport(&mut g, release.clone()), Ok(()));
    assert!(!r.sounds_on(11));
    assert_eq!(
        r.transport(
            &mut g,
            TransportAction::Go {
                list,
                audition: false
            }
        ),
        Ok(())
    );
    assert!(r.active(12));
    let to = TransportAction::SetPlayhead {
        list,
        cue: Some(id(11)),
    };
    assert_eq!(r.transport(&mut g, to), Ok(()));
    assert_eq!(active(&r), Some(main));
    r.s.transport(TransportAction::PlayheadNext { list });
    assert_eq!(active(&r), Some(list));
    r.s.transport(TransportAction::PlayheadPrevious { list });

    // A press and its release sent together: the release was meant for it.
    let now = Some(r.door.clock().now_ms());
    let first = |id| {
        edit(
            id,
            set(
                1,
                CueProperty::Notes {
                    value: "a".into(),
                    runs: vec![],
                },
            ),
        )
    };
    assert!(g.send(first, now));
    let next = |id| {
        edit(
            id,
            set(
                2,
                CueProperty::Notes {
                    value: "b".into(),
                    runs: vec![],
                },
            ),
        )
    };
    assert!(g.send(next, now));
    assert!(g.send(
        |id| ClientMessage::Transport {
            id,
            action: press.clone()
        },
        now
    ));
    assert!(g.send(
        |id| ClientMessage::Transport {
            id,
            action: release.clone()
        },
        now
    ));
    for _ in 0..5 {
        r.wait(20);
        r.s.tick();
    }
    assert!(!r.sounds_on(11), "called off");

    // In Show Mode it only watches.
    r.host(Request::SetShowMode { on: true });
    for action in [press, release] {
        assert_eq!(
            r.transport(&mut g, action),
            Err(ErrorCode::ShowModeViewOnly)
        );
    }
}

/// A list's triggers and settings take Edit, its undo is the guest's own, and what is this
/// computer's stays so: its templates and the switch for incoming timecode.
#[test]
fn a_guest_edits_a_lists_settings_and_neither_templates_nor_the_timecode_switch() {
    let mut r = two_lists();
    let mut g = r.join(1, EDIT);
    let mut watches = r.join(2, openlab_core::NEW_GUEST_RIGHTS);
    let armed = |r: &Rig| r.s.control().workspace().cue_lists[1].settings.armed;
    let disarm = list_set(CueProperty::Armed { value: false });
    let refused = r.edit(&mut watches, disarm.clone());
    assert_eq!(refused, Err(ErrorCode::NeedsEdit));
    assert_eq!(r.edit(&mut g, disarm), Ok(()));
    assert!(!armed(&r));
    r.host_edit(list_set(CueProperty::Flagged { value: true }));
    r.wait(100);
    assert_eq!(r.undo(&mut g), Ok(()));
    let settings = &r.s.control().workspace().cue_lists[1].settings;
    assert!(settings.armed && settings.flagged);

    r.host(Request::SetGuestRights {
        key: key(1),
        rights: CollabRights::ALL.into(),
    });
    let name = || "Tour".to_owned();
    for request in [
        Request::SetTimecodeInputOverride { disabled: true },
        Request::SetNetworkInputOverrides {
            external_disabled: true,
            local_disabled: true,
        },
        Request::ListTemplates,
        Request::SaveTemplate {
            name: name(),
            replace: true,
        },
        Request::NewFromTemplate { name: Some(name()) },
        Request::RenameTemplate {
            name: name(),
            new_name: "Mine".into(),
        },
        Request::DeleteTemplate { name: name() },
        Request::SetDefaultTemplate { name: None },
    ] {
        let id = g.id();
        let answer = r.answer(&mut g, ClientMessage::Request { id, request });
        assert_eq!(answer, Err(ErrorCode::HostOnly));
    }
    assert!(!r.s.control().timecode_input_disabled());
    assert_eq!(r.s.control().network_input_disabled(), (false, false));
    assert!(!r.env.dirs.templates_dir().exists());
}

/// A workspace made from a template of a shared show is not shared, unsaved or saved.
#[test]
fn a_workspace_from_a_shared_shows_template_is_not_shared() {
    let mut r = rig(memos(1));
    r.host(Request::SaveTemplate {
        name: "Tour".into(),
        replace: false,
    });
    let template = DocSource::Template(Some("Tour".into()));
    let new = r.s.open_doc(template).unwrap();
    let path = r.env.show_dir().join("New.openlab");
    let mut ask = |request| {
        let id = r.s.request_id();
        match outcome(
            r.s.send_doc(new, ClientMessage::Request { id, request })
                .last(),
        ) {
            Outcome::Ok(ok) => ok.data,
            Outcome::Error(e) => panic!("{e:?}"),
        }
    };
    let shared = |data| match data {
        Some(ResultData::Collaboration(state)) => state.sharing,
        other => panic!("{other:?}"),
    };
    assert!(!shared(ask(Request::Collaboration)));
    let path = path.to_str().unwrap().to_owned();
    ask(Request::SaveAs { path });
    assert!(!shared(ask(Request::Collaboration)));
}

/// The cues of a guest that is gone play on, the ones it may have been holding too: a held cue
/// and a clicked one look the same from here.
#[test]
fn the_cues_of_a_guest_that_is_gone_play_on() {
    let mut r = rig(vec![hold(1), long(2)]);
    let mut g = r.join(1, CONTROL);
    for n in 1..=2 {
        assert_eq!(r.transport(&mut g, start_cue(n)), Ok(()));
    }
    r.host(Request::SetShowMode { on: true });
    drop(g);
    r.s.tick();
    assert!(r.sounds_on(1) && r.sounds_on(2));
}

/// What `/panicInTime` asks of the show computer, and the same asked by a guest: the sound fades over that
/// time and not the show's, the wait ends at once, and the other computer is told both.
#[test]
fn a_timed_panic_is_seen_on_another_computer() {
    let rate = u64::from(RATE);
    let sound = wav(&dc(20 * RATE as usize, 0.5));
    let mut r = rig(vec![audio(1, &sound, 0), long(2)]);
    r.host_edit(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::PanicDuration { value: 3.0 },
    });
    let mut g = r.join(1, CONTROL);
    let told = |r: &mut Rig, g: &Guest| {
        let out = r.s.take_outbound_tagged();
        let sent: Vec<_> = out.iter().filter_map(|m| g.feed.broadcast(m)).collect();
        [1, 2].map(|n| states(&sent, id(n)).last().map(|(state, _)| *state))
    };
    for from_guest in [false, true] {
        for n in 1..=2 {
            r.s.transport(start_cue(n));
        }
        r.s.run(BLOCK * 4);
        assert_eq!(told(&mut r, &g), [Some(WireCueState::Running); 2]);
        let panic = TransportAction::Panic { over: Some(1.0) };
        if from_guest {
            assert_eq!(r.transport(&mut g, panic), Ok(()));
        } else {
            r.s.transport(panic);
        }
        r.s.run(rate - 8 * BLOCK);
        let fading = [Some(WireCueState::Stopping), Some(WireCueState::Idle)];
        assert_eq!(told(&mut r, &g), fading, "from the guest: {from_guest}");
        r.s.run(10 * BLOCK);
        let over = [Some(WireCueState::Idle), None];
        assert_eq!(told(&mut r, &g), over, "from the guest: {from_guest}");
    }
}

/// Nor does its going start anything: a cue that has been set to start again as its trigger is
/// let go stays in the run it is in.
#[test]
fn a_guest_that_vanishes_starts_nothing_again() {
    let mut r = rig(vec![hold(1)]);
    let mut g = r.join(1, CONTROL);
    assert_eq!(r.transport(&mut g, start_cue(1)), Ok(()));
    let restart = CueProperty::SecondTrigger {
        value: SecondTrigger::HardStopAndRestart,
    };
    r.host_edit(set(1, restart));
    let run = |r: &Rig| r.s.control().engine().run_of(id(1));
    let before = run(&r);
    assert!(before.is_some());
    r.s.run(BLOCK * 4);
    drop(g);
    r.s.tick();
    r.s.run(BLOCK * 4);
    assert_eq!(run(&r), before);
}

/// Undo takes back the person's own last edit: a guest never undoes a setting of the show
/// computer's, nor it an edit of a guest's, and each is told of its own steps only.
#[test]
fn each_person_undoes_their_own_edits() {
    let mut r = rig(memos(2));
    let mut g = r.join(1, EDIT);
    r.host_edit(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::PanicDuration { value: 7.0 },
    });
    let told = g.document(&mut r.s).expect("told of the edit");
    assert!(!told.can_undo && told.undo_name.is_none());
    assert_eq!(r.undo(&mut g), Ok(()));
    let panic_duration = |r: &Rig| r.s.control().workspace().settings.panic_duration;
    assert_eq!(panic_duration(&r), 7.0);
    // The same gesture key from both is two gestures.
    let named = |id, n, name: &str| ClientMessage::Command {
        id,
        command: Box::new(rename(n, name)),
        coalesce: Some("drag".into()),
    };
    let host_id = r.s.request_id();
    r.s.send(named(host_id, 1, "host"));
    let id_ = g.id();
    assert_eq!(r.answer(&mut g, named(id_, 2, "guest")), Ok(()));
    assert!(g.document(&mut r.s).expect("told").can_undo);
    r.host_undo();
    assert_eq!(
        (r.cue(1).name.as_str(), r.cue(2).name.as_str()),
        ("cue 1", "guest")
    );
    assert_eq!(panic_duration(&r), 7.0);
    assert_eq!(r.undo(&mut g), Ok(()));
    assert_eq!(r.cue(2).name, "cue 2");
    assert!(!g.document(&mut r.s).expect("told").can_undo);
    r.host_undo();
    assert_eq!(panic_duration(&r), 0.1);
}

/// A guest is never told where the show is on the disk, what other shows are doing, nor an OSC
/// passcode: not by a broadcast, an answer, or a failure's text.
#[test]
fn everything_a_guest_is_sent_is_filtered() {
    let mut r = rig(vec![audio(1, Path::new("/private/a.wav"), 0)]);
    let mut g = r.join(1, EDIT);
    let second = r.s.open_doc(DocSource::New).unwrap();
    r.s.take_outbound();
    r.host_edit(rename(1, "x"));
    r.host_edit(Command::AddOscPasscode {
        index: 0,
        passcode: "8317".into(),
        rights: crate::common::rights(true, true, true),
    });
    let id = r.s.request_id();
    r.s.send_doc(
        second,
        edit(id, Command::RenameWorkspace { name: "y".into() }),
    );
    r.wait(5000);
    assert!(g.send(
        |id| ClientMessage::Request {
            id,
            request: Request::Snapshot
        },
        None
    ));
    assert!(g.send(
        |id| ClientMessage::Request {
            id,
            request: Request::Save
        },
        None
    ));
    r.s.tick();
    r.wait(100);
    r.s.settle_docs();
    let answers = g.outputs();
    let sent: Vec<ServerMessage> = (r.s.take_outbound_tagged().iter())
        .filter_map(|out| g.feed.broadcast(out))
        .chain(answers.into_iter().filter_map(|o| match o {
            GuestOutput::Message(m) => Some(*m),
            GuestOutput::Notice(_) => None,
        }))
        .collect();
    let mut kinds = std::collections::HashSet::new();
    let folder = r.env.root.path().to_str().unwrap().to_owned();
    for message in &sent {
        let text = serde_json::to_string(message).unwrap();
        for secret in [folder.as_str(), "/private", "8317"] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(!matches!(
            message,
            ServerMessage::Log { .. }
                | ServerMessage::Workspaces { .. }
                | ServerMessage::Collaboration { .. }
        ));
        kinds.insert(std::mem::discriminant(message));
    }
    assert!(
        sent.iter()
            .any(|m| matches!(m, ServerMessage::Snapshot { .. }))
    );
    assert!(
        sent.iter()
            .any(|m| matches!(m, ServerMessage::ModelChanged { .. }))
    );
    assert!(kinds.len() >= 4, "document and results too");
}

/// One guest that sends without end is refused what is over its share; the show computer's GO is
/// carried out in the wake it comes, and a wake does one edit or read, the guests in turn.
#[test]
fn a_guest_that_floods_the_show_delays_neither_a_go_nor_anyones_edit() {
    let mut r = rig(vec![long(1), long(2), long(3)]);
    let mut g = r.join(1, CollabRights::ALL);
    let mut quiet = r.join(2, EDIT);
    r.wait(100);
    r.s.tick();
    let now = Some(r.door.clock().now_ms());
    let taken = (0..100)
        .filter(|n| g.send(|id| edit(id, rename(3, &n.to_string())), now))
        .count();
    assert_eq!(taken, 8);
    let taken = (0..100)
        .filter(|_| {
            let action = start_cue(2);
            g.send(|id| ClientMessage::Transport { id, action }, now)
        })
        .count();
    assert_eq!(taken, 8);
    assert!(quiet.send(|id| edit(id, rename(1, "quiet")), now));
    let revision = r.s.control().revision();
    go(&mut r.s);
    assert!(r.active(1), "before anything of the guests'");
    r.s.tick();
    assert_eq!(r.s.control().revision(), revision + 1);
    r.s.tick();
    assert_eq!(r.cue(1).name, "quiet", "the guests take turns");
    // Nothing more is taken until answers are read.
    let save = |id| ClientMessage::Request {
        id,
        request: Request::Save,
    };
    assert!(!g.send(save, now));
    assert!(!g.results().is_empty());
    assert!(g.send(save, now));
}

/// A stop is never refused for how much a guest sent, or left unread, and goes ahead of all it
/// has waiting.
#[test]
fn no_limit_keeps_a_stop_out() {
    let mut r = rig(vec![long(1), long(2), long(3)]);
    let mut g = r.join(1, CollabRights::ALL);
    start(&mut r.s, 1);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let stop = |n| TransportAction::Stop {
        cue: id(n),
        fade_out: None,
    };
    for _ in 0..300 {
        assert!(g.send(transport(stop(2)), None));
        r.s.tick();
    }
    while g.send(|id| edit(id, rename(3, "x")), None) {}
    assert!(g.send(transport(TransportAction::PANIC), None));
    r.s.tick();
    assert!(!r.sounds_on(1));
    // Without a turn between them, too.
    start(&mut r.s, 1);
    let sent = (0..500).filter(|_| g.send(transport(TransportAction::HardStopAll), None));
    assert!(sent.count() >= 64);
    r.s.tick();
    assert!(!r.active(1));
    assert!(g.results().iter().all(Result::is_ok));
}

/// What a guest sends takes effect in the order it sent it: a cue it disarmed does not play on
/// its start, whatever else waits. A stop goes ahead, and the start it was meant for does not
/// come after it.
#[test]
fn a_start_never_overtakes_the_edit_before_it_nor_a_stop_the_start_before_it() {
    let mut r = rig(vec![long(1), long(2), long(3)]);
    let mut g = r.join(1, CollabRights::ALL);
    let ask = |request: Request| |id| ClientMessage::Request { id, request };
    let start_it = |n| {
        move |id| ClientMessage::Transport {
            id,
            action: start_cue(n),
        }
    };
    let now = Some(r.door.clock().now_ms());
    // A second snapshot waits for seconds, and holds nothing up behind it.
    assert!(g.send(ask(Request::Snapshot), now) && g.send(ask(Request::Snapshot), now));
    assert!(g.send(
        |id| edit(id, set(1, CueProperty::Armed { value: false })),
        now
    ));
    assert!(g.send(start_it(1), now) && g.send(start_it(2), now));
    for _ in 0..4 {
        r.wait(20);
        r.s.tick();
    }
    assert!(!r.cue(1).armed);
    assert!(!r.sounds_on(1) && r.sounds_on(2));

    // The start waits behind an edit; the stop goes ahead, and holds for it too.
    let now = Some(r.door.clock().now_ms());
    let stop = TransportAction::HardStop { cue: id(3) };
    assert!(g.send(|id| edit(id, rename(3, "a")), now));
    assert!(g.send(|id| edit(id, rename(3, "b")), now));
    assert!(g.send(start_it(3), now));
    assert!(g.send(|id| ClientMessage::Transport { id, action: stop }, now));
    for _ in 0..4 {
        r.wait(20);
        r.s.tick();
    }
    assert_eq!(r.cue(3).name, "b");
    assert!(!r.sounds_on(3));
    // One of the whole show calls off what waits.
    let now = Some(r.door.clock().now_ms());
    g.outputs();
    assert!(g.send(|id| edit(id, rename(3, "c")), now) && g.send(start_it(3), now));
    let action = TransportAction::HardStopAll;
    assert!(g.send(|id| ClientMessage::Transport { id, action }, now));
    for _ in 0..4 {
        r.wait(20);
        r.s.tick();
    }
    assert!(!r.active(3) && !r.active(2));
    let mut results = g.results();
    results.sort_by_key(Result::is_ok);
    assert_eq!(results, [Err(ErrorCode::CommandRefused), Ok(()), Ok(())]);
}

/// Each stop of the whole show a guest makes has its own place among what is started here: it stops
/// what came before it, a guest's own stop just before that or not, and nothing that came after it.
#[test]
fn every_stop_of_the_show_by_a_guest_has_its_own_place() {
    use TransportAction::{PauseAll, StopAll};
    const PANIC: TransportAction = TransportAction::PANIC;
    for (first, second) in [(PANIC, PANIC), (StopAll, StopAll), (PauseAll, PANIC)] {
        let mut r = rig((1..=2).map(long).collect());
        let mut g = r.join(1, CollabRights::ALL);
        let now = Some(r.door.clock().now_ms());
        // All of it comes while the loop is at something else.
        let inbox = r.s.inbox();
        let here = |n| {
            let (reply, _) = reply_channel();
            let message = ClientMessage::Transport {
                id: RequestId(0),
                action: start_cue(n),
            };
            inbox.send(Inbox::Client { message, reply }).unwrap();
        };
        let stop =
            |g: &mut Guest, action| g.send(|id| ClientMessage::Transport { id, action }, now);
        assert!(stop(&mut g, first.clone()));
        here(1);
        assert!(stop(&mut g, second.clone()));
        here(2);
        r.s.tick();
        assert!(!r.active(1) && r.active(2), "{first:?}, {second:?}");
        assert_eq!(g.results(), [Ok(()), Ok(())]);
    }
}

/// A stop is made once, when it is sent: a start of the guest's it was meant for is called off,
/// and what the show computer starts afterwards plays on. A playhead move before it still counts.
#[test]
fn a_guests_stop_never_comes_back_to_stop_a_later_run() {
    let mut r = rig(vec![long(1), long(2), long(3)]);
    let mut g = r.join(1, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let now = Some(r.door.clock().now_ms());
    for name in ["a", "b"] {
        assert!(g.send(|id| edit(id, rename(1, name)), now));
    }
    let list = list_id();
    let cue = Some(id(2));
    assert!(g.send(transport(TransportAction::SetPlayhead { list, cue }), now));
    assert!(g.send(transport(start_cue(3)), now));
    assert!(g.send(transport(start_cue(1)), now));
    let action = TransportAction::HardStop { cue: id(3) };
    assert!(g.send(transport(action), now));
    r.s.tick();
    start(&mut r.s, 3);
    for _ in 0..5 {
        r.wait(20);
        r.s.tick();
    }
    assert!(r.sounds_on(3) && r.sounds_on(1));
    assert_eq!(r.s.control().engine().playhead(list), Some(id(2)));
    let refused = g.results().into_iter().filter(Result::is_err);
    assert_eq!(
        refused.collect::<Vec<_>>(),
        [Err(ErrorCode::CommandRefused)]
    );
}

/// A batch that is too late for what it starts still stops and pauses what it names.
#[test]
fn the_stops_of_a_late_batch_are_carried_out_and_its_starts_are_not() {
    let mut r = rig(vec![long(1), long(2), long(3), long(4)]);
    let mut g = r.join(1, CONTROL);
    for n in [1, 2] {
        start(&mut r.s, n);
    }
    let now = Some(r.door.clock().now_ms());
    r.wait(2000);
    let batch = |stop, begin| {
        let actions = vec![stop, start_cue(begin)];
        |id| ClientMessage::Transport {
            id,
            action: TransportAction::Batch { actions },
        }
    };
    assert!(g.send(batch(TransportAction::HardStop { cue: id(1) }, 3), now));
    assert!(g.send(batch(TransportAction::Pause { cue: id(2) }, 4), None));
    r.s.tick();
    assert_eq!(g.results(), [Err(ErrorCode::TooLate); 2]);
    assert!(!r.sounds_on(1), "its stop was lost");
    assert_eq!(r.s.control().engine().state(id(2)), CueState::Paused);
    assert!(!r.active(3) && !r.active(4));

    // Without the right to it nothing of one is done.
    r.host(Request::SetGuestRights {
        key: key(1),
        rights: EDIT.into(),
    });
    start(&mut r.s, 1);
    assert!(g.send(batch(TransportAction::HardStop { cue: id(1) }, 3), now));
    r.s.tick();
    assert_eq!(g.results(), [Err(ErrorCode::NeedsControl)]);
    assert!(r.sounds_on(1) && !r.active(3));
}

/// A stop calls off what a waiting batch starts. What the batch stops and pauses is done in its place,
/// once: what the guest starts again after it plays on.
#[test]
fn the_stops_of_a_batch_called_off_are_carried_out_in_their_place() {
    let mut r = rig((1..=4).map(long).collect());
    let mut g = r.join(1, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let batch = |actions| transport(TransportAction::Batch { actions });
    let pause = |n| TransportAction::Pause { cue: id(n) };
    let resume = |n| TransportAction::Resume { cue: id(n) };
    let stop = |n| TransportAction::HardStop { cue: id(n) };
    let state = |r: &Rig, n| r.s.control().engine().state(id(n));
    let turns = |r: &mut Rig| {
        for _ in 0..5 {
            r.wait(20);
            r.s.tick();
        }
    };
    for n in [1, 2, 3] {
        start(&mut r.s, n);
    }
    assert_eq!(r.transport(&mut g, pause(2)), Ok(()));
    let now = Some(r.door.clock().now_ms());
    // Edits hold the batch up, so the stop goes ahead of it.
    let behind_edits = |g: &mut Guest| {
        for name in ["a", "b"] {
            assert!(g.send(|id| edit(id, rename(1, name)), now));
        }
    };
    behind_edits(&mut g);
    assert!(g.send(batch(vec![pause(1), stop(3), resume(2)]), now));
    let asked = RequestId(g.next);
    assert!(g.send(transport(start_cue(3)), now));
    assert!(g.send(transport(stop(2)), now));
    turns(&mut r);
    assert_eq!(state(&r, 1), CueState::Paused, "its pause was lost");
    assert!(!r.active(2), "the resume that was called off was made");
    assert!(r.sounds_on(3), "started again after the batch");
    let Some(Outcome::Error(told)) = g.answer_to(asked) else {
        panic!("told that all of it was done, or nothing");
    };
    assert_eq!(told.code, ErrorCode::CommandRefused);
    assert!(told.message.contains("only its stops"), "{told:?}");

    // Ahead of a GO that is made before the stop, no edit being in the way.
    let list = list_id();
    let go = TransportAction::Go {
        list,
        audition: false,
    };
    let to = TransportAction::SetPlayhead {
        list,
        cue: Some(id(4)),
    };
    let now = Some(r.door.clock().now_ms());
    assert!(g.send(transport(to), now));
    assert!(g.send(batch(vec![stop(3), resume(1)]), now));
    assert!(g.send(transport(go), now) && g.send(transport(stop(1)), now));
    r.s.tick();
    r.s.tick();
    assert!(!r.active(1) && !r.sounds_on(3) && r.sounds_on(4));
    let off = Err(ErrorCode::CommandRefused);
    assert_eq!(g.results(), [Ok(()), off, Ok(()), Ok(())]);

    // Pause All leaves a cue there to be stopped; after a stop of everything nothing is left.
    let now = Some(r.door.clock().now_ms());
    behind_edits(&mut g);
    assert!(g.send(
        batch(vec![
            stop(4),
            TransportAction::Preview {
                cue: id(2),
                audition: false
            }
        ]),
        now
    ));
    assert!(g.send(transport(TransportAction::PauseAll), now));
    turns(&mut r);
    assert!(!r.active(4) && !r.active(2));
    let now = Some(r.door.clock().now_ms());
    behind_edits(&mut g);
    assert!(g.send(batch(vec![pause(1), start_cue(2)]), now));
    assert!(g.send(transport(TransportAction::PANIC), now));
    r.s.tick();
    start(&mut r.s, 1);
    turns(&mut r);
    assert!(r.sounds_on(1) && !r.active(2));
}

/// Whether a stop or a pause of the whole show called the batch off, which had no turn yet.
#[test]
fn the_stops_of_a_batch_called_off_are_carried_out_though_its_sender_left() {
    let stop = |n| TransportAction::HardStop { cue: id(n) };
    for (then, other_paused) in [(stop(2), false), (TransportAction::PauseAll, true)] {
        let mut r = rig((1..=3).map(long).collect());
        let mut g = r.join(1, CollabRights::ALL);
        start(&mut r.s, 1);
        start(&mut r.s, 3);
        let now = Some(r.door.clock().now_ms());
        for name in ["a", "b"] {
            assert!(g.send(|id| edit(id, rename(1, name)), now));
        }
        let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
        let actions = vec![stop(1), start_cue(2)];
        assert!(g.send(transport(TransportAction::Batch { actions }), now));
        assert!(g.send(transport(then), now));
        drop(g);
        for _ in 0..5 {
            r.wait(20);
            r.s.tick();
        }
        assert!(!r.active(1), "its stop was lost");
        assert!(!r.active(2) && r.active(3));
        let state = r.s.control().engine().state(id(3));
        assert_eq!(state == CueState::Paused, other_paused);
    }
}

/// Its edits are dropped as it leaves, and with them the save that was to come after them.
#[test]
fn a_save_of_a_computer_that_left_is_not_made() {
    let mut r = rig((1..=3).map(long).collect());
    r.host(Request::Save);
    r.s.settle_docs();
    let on_disk = |r: &Rig| {
        let files = std::fs::read_dir(r.env.show_dir()).unwrap();
        let texts = files.filter_map(|f| std::fs::read_to_string(f.unwrap().path()).ok());
        texts.into_iter().any(|t| t.contains("half done"))
    };
    let mut g = r.join(1, CollabRights::ALL);
    start(&mut r.s, 1);
    let revision = r.s.control().revision();
    r.host_edit(rename(3, "half done"));
    r.s.tick();
    assert!(r.s.control().revision() > revision && !on_disk(&r));
    let now = Some(r.door.clock().now_ms());
    for name in ["a", "b"] {
        assert!(g.send(|id| edit(id, rename(1, name)), now));
    }
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let stop = |n| TransportAction::HardStop { cue: id(n) };
    let actions = vec![stop(1), start_cue(2)];
    assert!(g.send(transport(TransportAction::Batch { actions }), now));
    assert!(g.send(transport(stop(2)), now));
    let request = Request::Save;
    assert!(g.send(|id| ClientMessage::Request { id, request }, now));
    drop(g);
    for _ in 0..5 {
        r.wait(20);
        r.s.tick();
    }
    r.s.settle_docs();
    assert!(!r.active(1) && !on_disk(&r));
}

/// A stop of one cue leaves the guest's GO for another alone: the GO is made first, as it was
/// sent. Only behind an edit is it called off, as nobody knows what it will start.
#[test]
fn a_stop_calls_off_no_go_that_no_edit_holds_up() {
    let mut r = rig(vec![long(1), long(2), long(3)]);
    let mut g = r.join(1, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let list = list_id();
    let go = || {
        transport(TransportAction::Go {
            list,
            audition: false,
        })
    };
    let stop = |n| transport(TransportAction::HardStop { cue: id(n) });
    start(&mut r.s, 1);
    g.outputs();
    let now = Some(r.door.clock().now_ms());
    let cue = Some(id(2));
    assert!(g.send(transport(start_cue(3)), now));
    assert!(g.send(transport(TransportAction::SetPlayhead { list, cue }), now));
    assert!(g.send(go(), now));
    assert!(g.send(stop(1), now) && g.send(stop(3), now));
    r.s.tick();
    assert!(r.sounds_on(2) && !r.sounds_on(1) && !r.sounds_on(3));
    assert_eq!(g.results(), [Ok(()); 5]);

    // One that is late is refused for that, stop or no stop.
    r.wait(2000);
    assert!(g.send(go(), now) && g.send(stop(1), now));
    r.s.tick();
    assert_eq!(g.results(), [Err(ErrorCode::TooLate), Ok(())]);

    // Behind edits.
    let now = Some(r.door.clock().now_ms());
    for name in ["a", "b"] {
        assert!(g.send(|id| edit(id, rename(1, name)), now));
    }
    assert!(g.send(go(), now) && g.send(stop(1), now));
    for _ in 0..4 {
        r.wait(20);
        r.s.tick();
    }
    let refused = g.results().into_iter().filter(Result::is_err);
    let called_off = Err(ErrorCode::CommandRefused);
    assert_eq!(refused.collect::<Vec<_>>(), [called_off]);
}

/// More comes at once than a wake may start: the stop waits a wake for the GO before it, which
/// is not refused, and what was sent after the stop still comes after it.
#[test]
fn a_stop_waits_for_a_go_this_wake_can_no_longer_make() {
    let mut r = rig(vec![long(1), long(2), long(3)]);
    let mut g = r.join(1, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let list = list_id();
    let to = |n| {
        let cue = Some(id(n));
        transport(TransportAction::SetPlayhead { list, cue })
    };
    let go = || {
        transport(TransportAction::Go {
            list,
            audition: false,
        })
    };
    let stop = |n| transport(TransportAction::HardStop { cue: id(n) });
    start(&mut r.s, 1);
    g.outputs();
    let now = Some(r.door.clock().now_ms());
    for n in [3, 1, 3, 2] {
        assert!(g.send(to(n), now));
    }
    assert!(g.send(go(), now) && g.send(stop(1), now));
    assert!(g.send(transport(start_cue(1)), now));
    r.s.tick();
    assert!(!r.active(2), "a wake starts and moves four at most");
    r.s.tick();
    assert!(r.active(2));
    assert_eq!(g.results(), [Ok(()); 7]);
    assert!(r.sounds_on(1), "started again after the stop");
}

/// Playhead moves and GOs without end, from every other guest, hold a guest's stop up for a few
/// wakes and no longer, and a wake makes no more of them for that.
#[test]
fn a_flood_of_moves_never_holds_a_stop_back_for_long() {
    let mut r = rig(vec![long(1), long(2), long(3)]);
    let mut flood: Vec<Guest> = (1..=15).map(|n| r.join(n, CollabRights::ALL)).collect();
    let mut last = r.join(16, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let list = list_id();
    let to = |n| {
        let cue = Some(id(n));
        transport(TransportAction::SetPlayhead { list, cue })
    };
    let go = || {
        transport(TransportAction::Go {
            list,
            audition: false,
        })
    };
    let stop = |n| transport(TransportAction::HardStop { cue: id(n) });
    start(&mut r.s, 1);
    let mut stopped_after = None;
    // Which of what each sent is a stop: nothing else of theirs may be made without a bound.
    let mut stops = BTreeSet::new();
    for wake in 0..40 {
        let now = Some(r.door.clock().now_ms());
        for (who, g) in flood.iter_mut().enumerate() {
            // The GO last, so that the stop after it waits for all of them.
            for _ in 0..7 {
                g.send(to(3), now);
            }
            g.send(go(), now);
            g.send(stop(2), now);
            stops.insert((who, g.next));
        }
        if wake == 5 {
            assert!(last.send(to(3), now) && last.send(go(), now));
            assert!(last.send(stop(1), now));
        }
        r.s.tick();
        let mut made = 0;
        for (who, g) in flood.iter_mut().enumerate() {
            for out in g.outputs() {
                if let GuestOutput::Message(m) = out
                    && let ServerMessage::Result { id, outcome } = *m
                    && !stops.contains(&(who, id.0))
                {
                    made += usize::from(matches!(outcome, Outcome::Ok(_)));
                }
            }
        }
        assert!(made <= 4, "{made} in one wake");
        if wake >= 5 && !r.active(1) {
            stopped_after.get_or_insert(wake - 5);
        }
        r.wait(5);
    }
    assert!(stopped_after.is_some_and(|w| w <= 8), "{stopped_after:?}");
}

/// A panic waits in no queue: whatever else a guest has waiting, it is carried out, and an "ok"
/// means it was. A start sent after it is not called off.
#[test]
fn a_panic_shares_no_queue_with_anything() {
    let mut r = rig(vec![long(1), long(2)]);
    let mut g = r.join(1, CollabRights::ALL);
    start(&mut r.s, 1);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    for _ in 0..70 {
        g.send(transport(TransportAction::StopPreview { cue: None }), None);
        let stops = (1..=1000).map(|n| TransportAction::Stop {
            cue: id(n + 100),
            fade_out: None,
        });
        let actions = stops.collect();
        g.send(transport(TransportAction::Batch { actions }), None);
    }
    let now = Some(r.door.clock().now_ms());
    let panic = g.id();
    let message = transport(TransportAction::PANIC)(panic);
    g.line.send(message, None).unwrap();
    assert!(!g.send(transport(start_cue(2)), now), "starts have a limit");
    r.s.tick();
    assert!(!r.sounds_on(1));
    assert!(matches!(g.answer_to(panic), Some(Outcome::Ok(_))));
    assert!(g.send(transport(TransportAction::HardStopAll), now));
    assert!(g.send(transport(start_cue(2)), now));
    // After every stop sent before it: a wake carries out a thousand.
    for _ in 0..17 {
        r.s.tick();
    }
    assert!(r.active(2));
}

/// What a guest stops in one message is stopped as one: a child further on in it, of a group that
/// is panicked, fades with the group and is not pressed a second time.
#[test]
fn a_guests_panic_of_many_cues_is_one_press() {
    let path = wav(&dc(8000, 0.5));
    let mut child = audio(2, &path, 0);
    child.number = None;
    let group = CueKind::Group {
        crossfade: Default::default(),
        mode: GroupMode::Timeline,
        children: vec![child],
    };
    let cues = std::iter::once(cue(1, group)).chain((3..=131).map(long));
    let mut r = rig(cues.collect());
    let mut g = r.join(1, CONTROL);
    start(&mut r.s, 1);
    r.s.run(BLOCK * 4);
    assert!(r.active(2));
    let actions = std::iter::once(1).chain(3..=131).chain([2]);
    let action = TransportAction::Batch {
        actions: (actions.map(|n| TransportAction::PanicCue { cue: id(n) })).collect(),
    };
    assert_eq!(r.transport(&mut g, action), Ok(()));
    assert_eq!(r.s.control().engine().state(id(2)), CueState::Stopping);
}

/// No message makes a wake dear: a batch that starts or stops very many cues is
/// refused whole, one that is let in is carried out whole, and an edit is held to what it costs in this
/// show, however few cues or commands it has.
#[test]
fn what_a_guests_message_costs_is_bounded_on_every_path() {
    let cues: Vec<Cue> = (1..=2000).map(long).collect();
    let mut r = rig(cues);
    let mut g = r.join(1, CollabRights::ALL);
    let batch = |action: &dyn Fn(u128) -> TransportAction, n| TransportAction::Batch {
        actions: (1..=n).map(action).collect(),
    };
    let starts = |n| batch(&start_cue, n);
    assert_eq!(
        r.transport(&mut g, starts(2000)),
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(r.transport(&mut g, starts(50)), Ok(()));
    let stop = |n| TransportAction::HardStop { cue: id(n) };
    assert_eq!(
        r.transport(&mut g, batch(&stop, 1001)),
        Err(ErrorCode::BadRequest)
    );
    r.s.transport(starts(1000));
    let running = |r: &Rig| (1..=1000).filter(|n| r.active(*n)).count();
    assert_eq!(running(&r), 1000);
    let action = batch(&stop, 1000);
    assert!(g.send(|id| ClientMessage::Transport { id, action }, None));
    // Gone at once: they all stop, in one wake.
    drop(g);
    r.s.tick();
    assert_eq!(running(&r), 0);

    let mut g = r.join(1, EDIT);
    let adds = (0..250).map(|n| Command::AddCue {
        at: Position {
            list: list_id(),
            parent: None,
            index: 7 * n,
        },
        cue: cue(20_000 + n as u128, CueKind::Memo),
        auto_number: false,
    });
    let adds = Command::Transaction {
        commands: adds.collect(),
    };
    assert_eq!(r.edit(&mut g, adds), Err(ErrorCode::BadRequest));
    // Nor by adding up: the undo of a gesture costs no more than an edit may.
    for k in 0..10u128 {
        let ids = (1..=100).map(|n| id(n + 100 * k)).collect();
        let property = CueProperty::Flagged { value: true };
        let id = g.id();
        let message = ClientMessage::Command {
            id,
            command: Box::new(Command::BatchSet { ids, property }),
            coalesce: Some("drag".into()),
        };
        assert_eq!(r.answer(&mut g, message), Ok(()));
    }
    assert_eq!(r.undo(&mut g), Ok(()));
    let flagged = (r.s.control().workspace().cues())
        .filter(|c| c.flagged)
        .count();
    assert!((700..1000).contains(&flagged), "{flagged}");
}

/// Letting go of a trigger that starts its cue again is a start, and waits as one: however many
/// come, from a guest that may only watch too, few wait, and what it sends next has its turn.
#[test]
fn releases_that_start_a_cue_again_pile_up_nowhere() {
    let mut again = long(1);
    again.second_trigger = SecondTrigger::HardStopAndRestart;
    again.second_trigger_on_release = true;
    let mut r = rig(vec![again, long(2)]);
    let mut g = r.join(1, openlab_core::NEW_GUEST_RIGHTS);
    g.outputs();
    let release = |id| ClientMessage::Transport {
        id,
        action: released(1),
    };
    let now = Some(r.door.clock().now_ms());
    for _ in 0..3 {
        for _ in 0..5000 {
            g.send(release, now);
        }
        for _ in 0..10 {
            r.s.tick();
            r.wait(5);
        }
    }
    let flag = set(2, CueProperty::Flagged { value: true });
    assert!(g.send(|id| edit(id, flag), None));
    for _ in 0..50 {
        r.s.tick();
        r.wait(5);
    }
    assert!(r.cue(2).flagged, "it waits behind thousands of releases");
    assert!(!r.active(1));
}

/// A wake does one dear thing for guests, however what they sent hangs together: not the starts a
/// stop waits for one after another, nor a read on top of them.
#[test]
fn a_wake_does_one_dear_piece_of_guests_work() {
    let mut r = rig((1..=6).map(long).collect());
    let mut g = r.join(1, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    start(&mut r.s, 6);
    g.outputs();
    let list = list_id();
    let now = Some(r.door.clock().now_ms());
    let ask = |id| ClientMessage::Request {
        id,
        request: Request::Snapshot,
    };
    assert!(g.send(ask, None));
    assert!(g.send(transport(start_cue(3)), now) && g.send(transport(start_cue(4)), now));
    let go = TransportAction::Go {
        list,
        audition: false,
    };
    assert!(g.send(transport(go), now));
    assert!(g.send(transport(TransportAction::HardStop { cue: id(6) }), now));
    // Whatever is done takes 3 ms.
    let step = Arc::clone(&r.time.step_ms);
    step.store(3, Ordering::Release);
    r.s.tick();
    assert_eq!(g.results().len(), 1);
    r.s.tick();
    assert_eq!(g.results().len(), 1);
    step.store(0, Ordering::Release);
    for _ in 0..5 {
        r.wait(20);
        r.s.tick();
    }
    assert_eq!(g.results(), [Ok(()); 3]);
    assert!(r.active(3) && r.active(4) && !r.active(6));
}

/// An edit or a read of a guest's is put off when the show computer's own work or stops took much
/// of the wake already, for one wake and no longer: also when that goes on without end and each
/// edit costs more than a whole wake's budget.
#[test]
fn guests_edits_and_reads_leave_the_wake_of_a_dear_go_alone() {
    let mut r = rig((1..=4).map(long).collect());
    let mut a = r.join(1, CollabRights::ALL);
    let mut b = r.join(2, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let ask = |id| ClientMessage::Request {
        id,
        request: Request::Snapshot,
    };
    a.outputs();
    b.outputs();
    let step = Arc::clone(&r.time.step_ms);
    // Whatever is done takes 3 ms: the show computer's GO too.
    step.store(3, Ordering::Release);
    let now = Some(r.door.clock().now_ms());
    assert!(a.send(|id| edit(id, rename(1, "a")), now));
    r.s.transport(start_cue(2));
    r.s.tick();
    assert!(
        r.active(2) && r.cue(1).name != "a",
        "in one wake with the GO"
    );
    r.s.transport(start_cue(3));
    r.s.tick();
    assert!(r.active(3) && r.cue(1).name == "a", "put off twice");
    assert_eq!(a.results(), [Ok(())]);

    // Behind stops as behind a GO.
    r.wait(100);
    let now = Some(r.door.clock().now_ms());
    assert!(b.send(transport(TransportAction::HardStop { cue: id(2) }), now));
    assert!(a.send(|id| edit(id, rename(1, "again")), now));
    r.s.tick();
    assert!(!r.active(2) && r.cue(1).name == "a");
    r.s.tick();
    assert_eq!(r.cue(1).name, "again");
    a.outputs();
    b.outputs();

    // A dear GO in every wake, and edits without end beside the reads: each has its turns.
    let (mut edits, mut reads) = (0, 0);
    for wake in 0..60 {
        r.wait(6000);
        let now = Some(r.door.clock().now_ms());
        a.send(|id| edit(id, rename(1, &format!("{wake}"))), now);
        b.send(ask, now);
        r.s.transport(start_cue(4));
        r.s.tick();
        let (edited, read) = (a.results().len(), b.results().len());
        assert!(edited + read <= 1, "one a wake");
        edits += edited;
        reads += read;
    }
    assert!(edits >= 10 && reads >= 10, "{edits} edits, {reads} reads");
}

/// What one guest sends in every wake, by letters: `e` an edit, `s` two moves of the playhead (they
/// wait as starts do), `r` a read, `x` a stop, and `l`: it leaves every third wake and comes back.
///
/// The most wakes that anybody had an edit or a start waiting, or a read, and none was done.
/// `step`: how long each piece takes at least, in ms; `host`: the show computer starts a cue in
/// every wake.
fn longest_wait(mix: &[&str], step: u64, host: bool) -> usize {
    let mut r = rig((1..=4).map(long).collect());
    let numbers = 1..=u8::try_from(mix.len()).unwrap();
    let mut guests: Vec<Guest> = (numbers.clone())
        .map(|n| r.join(n, CollabRights::ALL))
        .collect();
    let read = |id| ClientMessage::Request {
        id,
        request: Request::ListPatchMappings,
    };
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    // What waits: edits and starts, reads, stops.
    let mut sent = vec![[const { BTreeSet::new() }; 3]; mix.len()];
    let mut waits = vec![[0; 2]; mix.len()];
    let mut longest = 0;
    guests.iter_mut().for_each(|guest| drop(guest.outputs()));
    let clock_step = Arc::clone(&r.time.step_ms);
    clock_step.store(step, Ordering::Release);
    for wake in 0..100usize {
        r.wait(50);
        let mut coming = Vec::new();
        for (((n, guest), what), sent) in numbers.clone().zip(&mut guests).zip(mix).zip(&mut sent) {
            let now = Some(r.door.clock().now_ms());
            if what.contains('l') && wake % 3 == 2 {
                let joining = r.door.join(JoinRequest {
                    key: key(n),
                    name: format!("Desk {n}"),
                    address: "192.0.2.1".into(),
                    workspace: None,
                });
                coming.push((n, joining));
                continue;
            }
            if what.contains('e')
                && guest.send(|id| edit(id, rename(1, &format!("{n} {wake}"))), now)
            {
                sent[0].insert(guest.next);
            }
            for _ in 0..if what.contains('s') { 2 } else { 0 } {
                if guest.send(transport(head_to(3)), now) {
                    sent[0].insert(guest.next);
                }
            }
            if what.contains('r') && guest.send(read, now) {
                sent[1].insert(guest.next);
            }
            let stop = TransportAction::HardStop { cue: id(2) };
            if what.contains('x') && guest.send(transport(stop), now) {
                sent[2].insert(guest.next);
            }
        }
        if host {
            r.s.transport(start_cue(4));
        }
        r.s.tick();
        for (((n, guest), sent), waits) in (numbers.clone().zip(&mut guests))
            .zip(&mut sent)
            .zip(&mut waits)
        {
            if let Some((_, joining)) = coming.iter_mut().find(|(of, _)| *of == n) {
                // One joins a wake.
                let (line, feed) = loop {
                    match joining.answer.try_recv() {
                        Ok(JoinAnswer::Joined(line, feed, _)) => break (line, feed),
                        Ok(_) => panic!("did not come back"),
                        Err(_) => r.s.tick(),
                    };
                };
                let next = 0;
                *guest = Guest { line, feed, next };
                (*sent, *waits) = Default::default();
            }
            let mut done = Vec::new();
            for output in guest.outputs() {
                if let GuestOutput::Message(m) = output
                    && let ServerMessage::Result { id, .. } = *m
                {
                    done.push(id.0);
                }
            }
            let before = sent.each_ref().map(BTreeSet::len);
            for sent in sent.iter_mut() {
                sent.retain(|id| !done.contains(id));
            }
            // Its own stops go first, and a read waits for the edits and starts sent before it.
            let [effect, read, stop] = sent.each_ref().map(|sent| sent.first().copied());
            let next = [
                effect.is_some() && stop.is_none(),
                read.is_some_and(|read| effect.is_none_or(|effect| read < effect)),
            ];
            let done = [sent[0].len() < before[0], sent[1].len() < before[1]];
            for ((wait, next), done) in waits.iter_mut().zip(next).zip(done) {
                *wait = if next && !done { *wait + 1 } else { 0 };
                longest = longest.max(*wait);
            }
        }
    }
    longest
}

/// Whatever some guests send without end, and however dear it is, everybody's next edit, start and
/// read is done within a few wakes for each guest.
#[test]
fn what_guests_send_without_end_keeps_no_other_guest_waiting() {
    // The step of 0: a wake makes four starts, however cheap they are.
    let mixes: [(&[&str], u64, bool); 12] = [
        (&["e", "r", "e"], 3, false),
        (&["r", "e", "r"], 3, false),
        (&["s", "s"], 3, false),
        (&["s", "e", "r"], 3, false),
        (&["s", "e", "e"], 1, false),
        (&["esr", "s", "er"], 3, false),
        (&["sr", "e"], 3, true),
        (&["s", "s", "s", "s", "s", "s"], 0, false),
        (&["s", "s", "s", "s", "s", "e", "r"], 0, true),
        (&["sl", "s", "e", "r"], 3, false),
        (&["el", "rl", "e", "r"], 3, false),
        (&["x", "s", "e", "r"], 3, false),
    ];
    for (mix, step, host) in mixes {
        let longest = longest_wait(mix, step, host);
        assert!(longest <= 4 * mix.len(), "{mix:?}, {step} ms: {longest}");
    }
}

/// Every message, request, action and command the protocol has a sample of (and it has one of each
/// kind there is), from a guest without the right for it: refused by its reason, and nothing of
/// the show, this computer's settings or its files changes. With every right, what is the show
/// computer's alone is refused all the same, and each of the others is answered once.
#[test]
fn every_message_without_its_right_changes_nothing() {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/protocol/client"
    );
    let mut samples: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    samples.sort();
    let samples: Vec<_> = (samples.iter())
        .map(|path| {
            let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let text = std::fs::read_to_string(path).unwrap();
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            (name, json)
        })
        .collect();
    let with_id = |sample: &serde_json::Value, id: RequestId| -> ClientMessage {
        let mut sample = sample.clone();
        if sample.get("id").is_some() {
            sample["id"] = id.0.into();
        }
        serde_json::from_value(sample).unwrap()
    };

    let mut r = rig(vec![hold(1), long(2), cue(10, CueKind::Memo), long(11)]);
    r.host(Request::Save);
    r.s.settle_media();
    let state = |r: &Rig| {
        let control = r.s.control();
        let files = crate::common::names(&r.env.show_dir());
        let playhead = control.engine().playhead(list_id());
        (
            (control.workspace().clone(), control.machine().clone()),
            (files, playhead, control.engine().has_active_cues()),
        )
    };
    let mut refusals = 0;
    for (show_mode, given) in [
        (false, openlab_core::NEW_GUEST_RIGHTS),
        (false, EDIT),
        (false, CONTROL),
        (true, CollabRights::ALL),
        (false, CollabRights::ALL),
    ] {
        r.host(Request::SetShowMode { on: show_mode });
        let mut g = r.join(1, given);
        let before = state(&r);
        for (name, sample) in &samples {
            let id = g.id();
            let message = with_id(sample, id);
            let class = message_class(&message, r.s.control().workspace());
            let right = class.right();
            let allowed = rights_in_force(given, show_mode);
            if message.request_id().is_none() || right.is_some_and(|right| allowed.allows(right)) {
                continue;
            }
            let expected = match right {
                None => ErrorCode::HostOnly,
                _ if show_mode => ErrorCode::ShowModeViewOnly,
                Some(CollabRight::Edit) => ErrorCode::NeedsEdit,
                Some(_) => ErrorCode::NeedsControl,
            };
            assert_eq!(r.answer(&mut g, message), Err(expected), "{name}");
            assert!(state(&r) == before, "{name} changed something");
            refusals += 1;
        }
    }
    assert!(refusals > 3 * samples.len(), "{refusals}");

    let mut g = r.join(1, CollabRights::ALL);
    for (name, sample) in &samples {
        let id = g.id();
        let message = with_id(sample, id);
        if message.request_id().is_none() {
            continue;
        }
        let now = r.door.clock().now_ms();
        if let Err(refused) = g.line.send(message, Some(now)) {
            assert!(code(outcome(Some(&refused))).is_err(), "{name}");
            continue;
        }
        let mut answers = 0;
        for _ in 0..2000 {
            r.s.wait_step();
            r.s.tick();
            // A snapshot is had once in five seconds.
            r.wait(1000);
            answers += g.results().len();
            if answers > 0 {
                break;
            }
        }
        r.s.tick();
        answers += g.results().len();
        assert_eq!(answers, 1, "{name}");
    }
    r.s.shutdown();
}

/// One guest's stops without end, each dear, keep neither another's edits and GOs waiting nor a
/// start of its own from coming after the stop it was sent after.
#[test]
fn stops_without_end_keep_nobody_elses_work_waiting() {
    let mut r = rig((1..=4).map(long).collect());
    let mut a = r.join(1, CollabRights::ALL);
    let mut b = r.join(2, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let stop = |n| transport(TransportAction::HardStop { cue: id(n) });
    let many = |n| {
        let actions = (0..n).map(|n| TransportAction::HardStop { cue: id(100 + n) });
        let actions = actions.collect();
        transport(TransportAction::Batch { actions })
    };
    start(&mut r.s, 1);
    // All the stops of a wake are used up when the turn comes to the other's.
    let now = Some(r.door.clock().now_ms());
    assert!(a.send(many(1000), now));
    assert!(b.send(stop(1), now) && b.send(transport(start_cue(1)), now));
    r.s.tick();
    r.s.tick();
    assert!(r.sounds_on(1), "started again after the stop");

    let step = Arc::clone(&r.time.step_ms);
    step.store(3, Ordering::Release);
    let now = Some(r.door.clock().now_ms());
    assert!(b.send(|id| edit(id, rename(2, "b")), now) && b.send(transport(start_cue(3)), now));
    for _ in 0..40 {
        for _ in 0..3 {
            a.send(stop(4), None);
        }
        r.s.tick();
    }
    assert_eq!(r.cue(2).name, "b");
    assert!(r.active(3));
}

/// Stops that took up a wake let the other work go first in the next, but no start its own later
/// stop is meant for: that is called off and never sounds.
#[test]
fn a_start_its_own_stop_is_meant_for_never_plays_behind_anothers_stops() {
    let mut r = rig((1..=4).map(long).collect());
    let mut a = r.join(1, CollabRights::ALL);
    let mut b = r.join(2, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    let stop = |n| transport(TransportAction::HardStop { cue: id(n) });
    let step = Arc::clone(&r.time.step_ms);
    b.outputs();
    let now = Some(r.door.clock().now_ms());
    step.store(3, Ordering::Release);
    assert!(a.send(stop(3), now) && a.send(stop(4), now));
    assert!(b.send(transport(start_cue(1)), now) && b.send(stop(1), now));
    for _ in 0..6 {
        r.s.tick();
        assert!(!r.active(1));
    }
    assert_eq!(b.results(), [Err(ErrorCode::CommandRefused), Ok(())]);
}

/// A stop of the whole show that took its time is a wake's dear piece: no start, edit or read
/// follows it there. A stop of a cue does, however long that one took.
#[test]
fn nothing_but_a_stop_follows_a_dear_stop_of_the_whole_show() {
    let mut r = rig((1..=4).map(long).collect());
    let mut a = r.join(1, CollabRights::ALL);
    let mut b = r.join(2, CollabRights::ALL);
    let transport = |action: TransportAction| |id| ClientMessage::Transport { id, action };
    start(&mut r.s, 1);
    start(&mut r.s, 2);
    a.outputs();
    b.outputs();
    let now = Some(r.door.clock().now_ms());
    let step = Arc::clone(&r.time.step_ms);
    step.store(3, Ordering::Release);
    assert!(a.send(transport(TransportAction::PauseAll), now));
    assert!(a.send(transport(TransportAction::ResumeAll), now));
    r.s.tick();
    assert_eq!(a.results(), [Ok(())]);
    assert_eq!(r.s.control().engine().state(id(1)), CueState::Paused);
    r.s.tick();
    assert_eq!(a.results(), [Ok(())]);
    assert_ne!(r.s.control().engine().state(id(1)), CueState::Paused);

    let now = Some(r.door.clock().now_ms());
    assert!(a.send(transport(TransportAction::PauseAll), now));
    assert!(b.send(transport(TransportAction::HardStop { cue: id(2) }), now));
    r.s.tick();
    assert!(!r.active(2));
    assert_eq!((a.results(), b.results()), (vec![Ok(())], vec![Ok(())]));
}

/// Even a guest that may only watch writes notes, in Show Mode too: long ones to many cues at
/// once are refused, and what it may send does not come faster than everyone can be sent it.
#[test]
fn a_guests_notes_fill_neither_the_undo_history_nor_the_clients() {
    let mut r = rig(memos(400));
    let mut g = r.join(1, openlab_core::NEW_GUEST_RIGHTS);
    r.host(Request::SetShowMode { on: true });
    let notes = |n: u128| Command::BatchSet {
        ids: (1..=n).map(id).collect(),
        property: CueProperty::Notes {
            value: "x".repeat(60_000),
            runs: Vec::new(),
        },
    };
    assert_eq!(r.edit(&mut g, notes(400)), Err(ErrorCode::BadRequest));
    r.wait(1000);
    assert!(g.send(|id| edit(id, notes(10)), None) && g.send(|id| edit(id, notes(5)), None));
    r.s.tick();
    let revision = r.s.control().revision();
    r.wait(250);
    r.s.tick();
    assert_eq!(r.s.control().revision(), revision, "600 kB take a while");
    r.wait(100);
    r.s.tick();
    assert_eq!(g.results(), [Ok(()), Ok(())]);
}

/// The notices about an undo that could not do all of its step.
fn undo_notices(s: &mut OfflineShow) -> Vec<String> {
    let warnings = changes(&s.take_outbound())
        .into_iter()
        .filter_map(|c| match c {
            openlab_core::protocol::RuntimeChange::Warning { warning } => Some(warning),
            _ => None,
        });
    warnings
        .filter_map(|w| match w {
            openlab_core::protocol::WireWarning::Notice { code, message, .. } => {
                (code == "undo_left_out").then_some(message)
            }
            _ => None,
        })
        .collect()
}

/// A guest that only sits there does not get the show computer's undo stuck: a cue renamed and
/// then deleted, which cannot be undone meanwhile, leaves a step with nothing to do.
#[test]
fn an_idle_guest_does_not_block_the_show_computers_undo() {
    let mut r = rig(memos(4));
    let _g = r.join(1, EDIT);
    r.host_edit(rename(1, "first"));
    r.host_edit(rename(2, "second"));
    r.host_edit(Command::RemoveCue { id: id(2) });
    r.s.take_outbound();
    r.host_undo();
    r.host_undo();
    assert_eq!(r.cue(1).name, "cue 1");
    assert_eq!(undo_notices(&mut r.s).len(), 1, "said, as its cue is gone");
}

/// The show computer undoes its own edit of what a guest set before: the guest's value is back,
/// also when the guest is gone.
#[test]
fn an_undo_puts_back_what_a_guest_who_left_had_set() {
    let mut r = rig(memos(1));
    let mut g = r.join(1, EDIT);
    assert_eq!(r.edit(&mut g, rename(1, "guest")), Ok(()));
    drop(g);
    r.s.tick();
    r.host_edit(rename(1, "host"));
    r.host_undo();
    assert_eq!(r.cue(1).name, "guest");
}

/// A cue the show computer deleted comes back by its undo though a guest took its number: without
/// it, and that is said.
#[test]
fn a_deleted_cue_comes_back_though_a_guest_took_its_number() {
    let mut r = rig(memos(4));
    r.host_edit(Command::RemoveCue { id: id(4) });
    let mut g = r.join(1, EDIT);
    let numbers = vec![openlab_core::NumberAssignment {
        id: id(1),
        number: Some("4".into()),
    }];
    assert_eq!(r.edit(&mut g, Command::SetCueNumbers { numbers }), Ok(()));
    r.s.take_outbound();
    r.host_undo();
    let numbers = |r: &Rig| {
        let show = r.s.control().workspace();
        let of = |n| show.find_cue(id(n)).map(|c| c.number.clone());
        (of(4), of(1))
    };
    assert_eq!(numbers(&r), (Some(None), Some(Some("4".into()))));
    let told = undo_notices(&mut r.s);
    let named = told.len() == 1 && told[0].contains("cue 4") && told[0].contains("number");
    assert!(named, "{told:?}");
}

/// A guest that may only watch flags a cue the show computer added: the undo still takes the cue
/// away, and not the edit before it.
#[test]
fn a_flag_does_not_take_away_the_undo_of_an_added_cue() {
    let mut r = rig(memos(2));
    r.host_edit(rename(1, "earlier"));
    let at = Position {
        list: list_id(),
        parent: None,
        index: 0,
    };
    r.host_edit(Command::AddCue {
        at,
        cue: cue(9, CueKind::Memo),
        auto_number: false,
    });
    let mut g = r.join(1, openlab_core::NEW_GUEST_RIGHTS);
    let flag = set(9, CueProperty::Flagged { value: true });
    assert_eq!(r.edit(&mut g, flag), Ok(()));
    r.host_undo();
    assert!(r.s.control().workspace().find_cue(id(9)).is_none());
    assert_eq!(r.cue(1).name, "earlier");
}

/// The whole show is copied for one person at most every five seconds, however often it joins,
/// and meanwhile the others and the show go on.
#[test]
fn a_person_gets_a_snapshot_every_five_seconds_also_by_joining_again() {
    let mut r = rig(memos(1));
    let ask = |id| ClientMessage::Request {
        id,
        request: Request::Snapshot,
    };
    let mut g = r.join(1, EDIT);
    assert!(g.send(ask, None) && g.send(ask, None));
    r.s.tick();
    assert_eq!(g.results(), [Ok(())]);
    for _ in 0..3 {
        g = r.join(1, EDIT);
        assert!(g.send(ask, None));
        r.wait(1000);
        r.s.tick();
        assert_eq!(g.results(), []);
    }
    let mut other = r.join(2, EDIT);
    assert_eq!(r.edit(&mut other, rename(1, "x")), Ok(()));
    r.wait(2000);
    r.s.tick();
    assert_eq!(g.results(), [Ok(())]);
}

/// A costly piece of a guest's work is followed by a rest four times as long, for all of them.
/// The wake that did it looks at the clock a few times more, which the rest counts from.
#[test]
fn guests_work_takes_a_fifth_of_the_loops_time_at_most() {
    let mut r = rig(memos(1));
    let mut g = r.join(1, EDIT);
    r.wait(1000);
    for name in ["a", "b"] {
        assert!(g.send(|id| edit(id, rename(1, name)), None));
    }
    // The clock is read as the work begins and as it ends: it takes 25 ms.
    let step = Arc::clone(&r.time.step_ms);
    step.store(25, Ordering::Release);
    r.s.tick();
    step.store(0, Ordering::Release);
    assert_eq!(r.cue(1).name, "a");
    // Longer than the time between two edits of one person.
    r.wait(24);
    r.s.tick();
    assert_eq!(r.cue(1).name, "a");
    r.wait(76);
    r.s.tick();
    assert_eq!(r.cue(1).name, "b");
}

/// Guests' waveforms are read two at a time over all of them, and one nobody waits for any more
/// is called off.
#[test]
fn guests_cannot_fill_the_waveform_reader() {
    let paths: Vec<PathBuf> = (0..4).map(|_| wav(&dc(4000, 0.5))).collect();
    let cues = (1u128..).zip(&paths).map(|(n, p)| audio(n, p, 0)).collect();
    let mut r = rig_with(cues, |c| c, |c| c.waveform = gated_waveform);
    let mut a = r.join(1, EDIT);
    let mut b = r.join(2, EDIT);
    gate(&paths[0]);
    let ask = |n: u128| {
        move |id_| ClientMessage::Request {
            id: id_,
            request: Request::Waveform {
                cue: id(n),
                start: 0.0,
                end: 1.0,
                buckets: 100,
            },
        }
    };
    assert!(a.send(ask(1), None) && a.send(ask(2), None));
    assert!(!a.send(ask(3), None), "two of one guest's in flight");
    assert!(b.send(ask(3), None));
    for _ in 0..5 {
        r.wait(100);
        r.s.tick();
    }
    assert_eq!(r.s.control().waveforms_pending(), 2);
    drop(a);
    r.wait(100);
    r.s.tick();
    release(&paths[0]);
    r.s.settle_media();
    r.wait(100);
    r.s.tick();
    r.s.settle_media();
    assert_eq!(b.results(), [Ok(())]);
    assert_eq!(r.s.control().waveforms_pending(), 0);
}

/// A guest that vanishes with everything under way leaves nothing: what was not done is not done,
/// its undo steps are gone, and its place is free.
#[test]
fn a_guest_that_vanishes_leaves_nothing_half_done() {
    let gate = Arc::new(Mutex::new(()));
    let held = gate.lock().unwrap();
    let check = {
        let gate = Arc::clone(&gate);
        Arc::new(move |_: &Path, _: &[MediaRef]| {
            drop(gate.lock().unwrap());
            true
        })
    };
    let cues = vec![audio(1, Path::new("old.wav"), 0), hold(2)];
    let mut r = rig_with(cues, |c| c.with_check(check), |_| {});
    let mut g = r.join(1, CollabRights::ALL);
    assert_eq!(r.edit(&mut g, rename(2, "mine")), Ok(()));
    let now = Some(r.door.clock().now_ms());
    assert!(g.send(|id| edit(id, file(1, "new.wav")), now));
    assert!(g.send(|id| edit(id, rename(1, "never")), now));
    r.wait(100);
    r.s.tick();
    let press = |id| ClientMessage::Transport {
        id,
        action: start_cue(2),
    };
    assert!(g.send(press, Some(r.door.clock().now_ms())));
    drop(g);
    r.s.tick();
    drop(held);
    r.wait(20_000);
    for _ in 0..20 {
        r.s.wait_step();
        r.s.tick();
    }
    assert!(
        !r.active(2),
        "a start behind an edit that was not begun is not either"
    );
    assert_eq!(r.cue(1).kind.media().unwrap().as_str(), "old.wav");
    assert_eq!(r.cue(1).name, "cue 1");
    let mut back = r.join(1, EDIT);
    assert_eq!(r.undo(&mut back), Ok(()));
    assert_eq!(r.cue(2).name, "mine", "not a step of the new visit");
    // Alone again, the show computer can undo what it adds.
    drop(back);
    r.s.tick();
    let at = Position {
        list: list_id(),
        parent: None,
        index: 0,
    };
    let add = |n| Command::AddCue {
        at: at.clone(),
        cue: cue(n, CueKind::Memo),
        auto_number: false,
    };
    r.host_edit(add(8));
    r.host_undo();
    let find = |r: &Rig, n| r.s.control().workspace().find_cue(id(n)).is_some();
    assert!(!find(&r, 8));
    let _g = r.join(1, EDIT);
    r.host_edit(add(9));
    r.host_undo();
    assert!(find(&r, 9), "while another person can edit it stays");
}

/// Whoever may not be there any more is told why and is gone at once, with what it had waiting.
#[test]
fn a_guest_is_let_go_when_its_access_or_the_show_ends() {
    let mut r = rig(memos(1));
    let end = |r: &mut Rig, request, why| {
        let mut g = r.join(1, EDIT);
        g.notices();
        let now = Some(r.door.clock().now_ms());
        assert!(g.send(|id| edit(id, rename(1, "waiting")), now));
        r.host(request);
        r.wait(100);
        r.s.tick();
        assert_eq!(
            g.outputs(),
            [GuestOutput::Notice(GuestNotice::Ended(why))],
            "{why:?}"
        );
        assert!(!g.send(|id| edit(id, rename(1, "after")), now));
        assert_eq!(r.cue(1).name, "cue 1");
    };
    end(
        &mut r,
        Request::SetSharing { on: false },
        RemoteEnd::AccessEnded,
    );
    r.host(Request::SetSharing { on: true });
    let nothing = Request::SetGuestRights {
        key: key(1),
        rights: CollabRights::NONE.into(),
    };
    end(&mut r, nothing, RemoteEnd::AccessEnded);
    assert_eq!(refusal(r.ask(1, true)), ErrorCode::NoAccess);
    r.host(Request::ForgetGuest { key: key(1) });
    end(
        &mut r,
        Request::ForgetGuest { key: key(1) },
        RemoteEnd::Forgotten,
    );
    let mut g = r.join(1, EDIT);
    g.notices();
    r.s.control_mut().close_doc(DocId(0), true).unwrap();
    r.s.tick();
    assert_eq!(g.notices(), [GuestNotice::Ended(RemoteEnd::ShowClosed)]);
}

/// A show shared before its first save is shared at the file it gets, and goes on being shared
/// where a Save As takes it: there, and not at the file it left. Guests stay joined.
#[test]
fn sharing_moves_with_the_first_save_and_a_save_as() {
    let mut r = rig_with(memos(1), |c| c, |c| c.show_path = None);
    let mut g = r.join(1, EDIT);
    g.notices();
    let (a, b) = (r.env.show_path(), r.env.show_dir().join("b/B.openlab"));
    std::fs::create_dir_all(b.parent().unwrap()).unwrap();
    let save_as = |r: &mut Rig, path: &Path| {
        r.host(Request::SaveAs {
            path: path.to_str().unwrap().to_owned(),
        });
    };
    let shared_at = |r: &Rig, path: &Path| {
        let style = openlab_core::PathStyle::host();
        let hash =
            openlab_core::path_hash(&openlab_core::to_portable(path.to_str().unwrap(), style));
        let ws: &Workspace = r.s.control().workspace();
        r.s.control().machine().is_shared(ws.id, Some(&hash))
    };
    save_as(&mut r, &a);
    assert!(shared_at(&r, &a));
    save_as(&mut r, &b);
    assert!(shared_at(&r, &b) && !shared_at(&r, &a));
    assert_eq!(r.edit(&mut g, rename(1, "still here")), Ok(()));
    // Opened again it is shared, and a copy of it elsewhere is not.
    r.host(Request::Save);
    r.s.control_mut().close_doc(DocId(0), true).unwrap();
    std::fs::copy(&b, &a).unwrap();
    let sharing = |r: &mut Rig, path: &Path| {
        let source = DocSource::Open {
            path: path.to_path_buf(),
            recovery: Default::default(),
            standby: None,
        };
        let doc = r.s.open_doc(source).unwrap();
        let state = r.host(Request::Collaboration);
        r.s.control_mut().close_doc(doc, true).unwrap();
        matches!(state, Some(ResultData::Collaboration(s)) if s.sharing)
    };
    assert!(sharing(&mut r, &b));
    assert!(!sharing(&mut r, &a));
}

/// Places are limited, and the same computer again takes its old place over.
#[test]
fn a_computer_joining_again_replaces_its_dead_link() {
    let mut r = rig(memos(1));
    let mut guests: Vec<Guest> = (0..MAX_GUESTS)
        .map(|n| r.join(u8::try_from(n).unwrap(), EDIT))
        .collect();
    assert_eq!(refusal(r.ask(99, true)), ErrorCode::CommandRefused);
    let again = r.join(0, EDIT);
    guests.push(again);
    assert!(!guests[0].send(|id| edit(id, rename(1, "old link")), None));
    let mut last = guests.pop().unwrap();
    assert_eq!(r.edit(&mut last, rename(1, "new link")), Ok(()));
}

/// Stands in for the link: what it is told, and what its thread would read at that moment.
#[derive(Default)]
struct StandIn {
    told: Mutex<Vec<String>>,
    door: std::sync::OnceLock<GuestDoor>,
}

impl HostLink for StandIn {
    fn set(&self, port: Option<u16>) {
        self.told.lock().unwrap().push(format!("{port:?}"));
    }
    fn state(&self) -> HostState {
        HostState {
            code: openlab_core::CollabCode::parse("1234-5678"),
            problem: Some("the port is taken".into()),
            ..HostState::default()
        }
    }
    fn code_expires_in(&self) -> Option<Duration> {
        Some(Duration::from_millis(90_500))
    }
    fn let_go(&self, key: &CollabKey, why: Bye) {
        let now = self.door.get().unwrap().admission(key);
        self.told.lock().unwrap().push(format!("{why:?} {now:?}"));
    }
    fn announce(&self, shows: Vec<SharedShow>) {
        let names: Vec<_> = shows.into_iter().map(|s| s.name).collect();
        let mut told = self.told.lock().unwrap();
        told.push(format!("announce {names:?}"));
    }
    fn stop(&self) {
        self.told.lock().unwrap().push("stop".into());
    }
}

/// The link listens only while a show is shared. A computer let go is off the list the link's
/// thread reads before the link is told, so one joining at that moment is refused; joining again
/// with a code gives it no more, and no less, than it was given. The code reaches the show
/// computer's app and nobody else.
#[test]
fn the_link_follows_the_sharing_and_never_admits_a_computer_just_let_go() {
    let link = Arc::new(StandIn::default());
    let given = Arc::clone(&link);
    let mut r = rig_with(
        memos(1),
        |c| {
            c.set_link(given);
            c.with_port(7)
        },
        |_| {},
    );
    assert!(link.door.set(r.door.clone()).is_ok());
    r.s.tick();
    let told = |link: &StandIn| std::mem::take(&mut *link.told.lock().unwrap());
    let [on, announced] = &told(&link)[..] else {
        panic!("told once to listen and once what to announce");
    };
    assert_eq!(on, "Some(7)");
    assert!(announced.starts_with("announce [\""), "{announced}");
    assert_eq!(r.door.admission(&key(1)), Admission::Unknown);
    let mut g = r.join(1, EDIT);
    assert_eq!(r.door.admission(&key(1)), Admission::Welcome);
    assert_eq!(r.remember(1), Ok(()));
    let rights = |r: &Rig| r.s.control().machine().guest_rights(&key(1));
    assert_eq!(rights(&r), Some(EDIT));

    let Some(ResultData::Collaboration(state)) = r.host(Request::Collaboration) else {
        panic!("no state");
    };
    let code = state.code.expect("the code is shown here");
    assert_eq!(code.expires_in, 90);
    assert_eq!(state.error.as_deref(), Some("the port is taken"));
    let code = String::from(code.code);
    assert_eq!(r.edit(&mut g, rename(1, "x")), Ok(()));
    let out = r.s.take_outbound_tagged();
    assert!(!out.is_empty());
    for out in out {
        if let Some(sent) = g.feed.broadcast(&out) {
            assert!(!serde_json::to_string(&sent).unwrap().contains(&code));
        }
        if !matches!(out.message, ServerMessage::Collaboration { .. }) {
            assert!(!serde_json::to_string(&out.message).unwrap().contains(&code));
        }
    }

    r.host(Request::SetGuestRights {
        key: key(1),
        rights: CollabRights::NONE.into(),
    });
    assert_eq!(r.remember(1), Ok(()));
    assert_eq!(
        rights(&r),
        Some(CollabRights::NONE),
        "a code gives no View back"
    );
    r.host(Request::ForgetGuest { key: key(1) });
    assert_eq!(told(&link), ["AccessEnded NoAccess", "Forgotten Unknown"]);
    r.host(Request::SetSharing { on: false });
    r.s.tick();
    r.s.shutdown();
    assert_eq!(told(&link), ["None", "announce []", "stop"]);
}

/// A show shared through the real link on the loopback.
struct Linked {
    r: Rig,
    listener: Arc<Listener>,
    broadcasts: Broadcasts,
    /// Drives the joining side.
    runtime: tokio::runtime::Runtime,
}

fn linked(cues: Vec<Cue>) -> Linked {
    let mut config = None;
    let mut r = rig_with(
        cues,
        |c| {
            let c = c.with_port(0);
            config = Some(c.clone());
            c
        },
        |_| {},
    );
    // Off until the link is there: it follows the sharing from then on.
    r.host(Request::SetSharing { on: false });
    r.s.tick();
    let key_file = r.env.root.path().join("collab.key");
    let broadcasts = Broadcasts::default();
    let mut listener = (r.door).listener_config(key_file, "Booth".into(), broadcasts.clone());
    listener.bind = std::net::Ipv4Addr::LOCALHOST.into();
    listener.rejoin_after = Duration::ZERO;
    // The clock stands still, so an allowance never comes back.
    let rates = &mut listener.handshakes;
    for rate in [
        &mut rates.per_address,
        &mut rates.per_net,
        &mut rates.strangers,
    ] {
        rate.burst = 1e9;
    }
    let listener = Arc::new(Listener::new(listener));
    config.unwrap().set_link(Arc::<Listener>::clone(&listener));
    r.host(Request::SetSharing { on: true });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let mut me = Linked {
        r,
        listener,
        broadcasts,
        runtime,
    };
    me.until("a code", |me| me.listener.state().code.is_some());
    me
}

impl Linked {
    /// Gives the control loop its turns, and guests its broadcasts, until `done`.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..30_000 {
            if done(self) {
                return;
            }
            self.r.s.wait_step();
            self.r.s.tick();
            self.pass_on();
        }
        panic!("never: {what}");
    }

    fn pass_on(&mut self) {
        for out in self.r.s.take_outbound_tagged() {
            self.broadcasts.offer(out, Some(100));
        }
    }

    /// Runs `work` beside the control loop.
    fn beside<T: Send + 'static>(
        &mut self,
        what: &str,
        work: impl Future<Output = T> + Send + 'static,
    ) -> T {
        let work = self.runtime.spawn(work);
        self.until(what, |_| work.is_finished());
        self.runtime.block_on(work).unwrap()
    }

    fn join(&mut self, credential: Credential) -> Joined {
        let port = self.listener.state().listening.unwrap();
        let own_key = self.r.env.root.path().join("laptop.key");
        let me = Hello {
            protocol: openlab_core::protocol::PROTOCOL_VERSION,
            version: "0.1.0".into(),
            name: "Laptop".into(),
            proof: None,
        };
        self.beside("a guest", async move {
            let long = Duration::from_secs(3600);
            let who = Identity::load_or_make(&own_key).unwrap().0;
            connect("127.0.0.1", port, &who, &credential, &me, long)
                .await
                .unwrap()
        })
    }

    /// Joins and takes its place at the show.
    fn seat(&mut self, credential: Credential) -> Joined {
        let mut joined = self.join(credential);
        self.beside("a place", async move {
            let workspace = None;
            joined.say(&FromGuest::Join { workspace }).await.unwrap();
            let mut told = false;
            loop {
                match joined.hear().await.unwrap() {
                    FromHost::Rights(_) => told = true,
                    // Until it is told it goes by a new guest's rights, and refuses a GO it may give.
                    FromHost::Part { .. } => {
                        assert!(told, "it knows its rights before it has its place");
                        return joined;
                    }
                    _ => {}
                }
            }
        })
    }

    fn seated(&mut self) -> bool {
        let Some(ResultData::Collaboration(state)) = self.r.host(Request::Collaboration) else {
            panic!("no state");
        };
        state.guests.iter().any(|g| g.address.is_some())
    }

    fn until_nobody_is_seated(&mut self) {
        for _ in 0..30_000 {
            if !self.seated() {
                return;
            }
            self.r.s.wait_step();
            self.r.s.tick();
        }
        panic!("the seat was never given back");
    }
}

/// The real link over the loopback, with the control loop behind it: a computer joins with the
/// code shown, is kept with View alone, and its link ends as it is forgotten.
#[test]
fn a_computer_joins_through_the_real_link_and_is_let_go() {
    let mut l = linked(memos(1));
    let code = l.listener.state().code.unwrap();
    let mut joined = l.join(Credential::Code(code));
    let guests = &l.r.s.control().machine().collaboration.guests;
    let (key, kept) = guests.iter().next().expect("kept");
    assert_eq!(kept.name, "Laptop");
    assert_eq!(kept.rights, openlab_core::NEW_GUEST_RIGHTS);
    let key = key.clone();
    l.r.host(Request::ForgetGuest { key });
    let long = Duration::from_secs(3600);
    let ended = l.beside("the end", async move { joined.follow(long).await });
    assert!(matches!(ended, Ended::Bye(Bye::Forgotten)));
    l.r.s.shutdown();
    assert_eq!(l.listener.state().listening, None);
}

/// Whatever a guest does to its link, the link ends, its place is given back and the show plays
/// on: it says what no engine says, sends without end and reads nothing, or reads nothing at all.
#[test]
fn a_hostile_or_deaf_guest_costs_its_own_link_only() {
    let mut l = linked(vec![long(1), long(2)]);
    let code = l.listener.state().code.unwrap();
    let joined = l.seat(Credential::Code(code));
    let known = Credential::Known(joined.host.key.clone());
    drop(joined);
    l.until_nobody_is_seated();
    start(&mut l.r.s, 1);

    let part = |end, bytes: &[u8]| FromGuest::Part {
        stream: Stream::Ordered,
        end,
        sent: None,
        bytes: bytes.to_vec(),
    };
    let save = br#"{"type":"request","id":1,"request":{"type":"save"}}"#;
    let hello = FromGuest::Hello(Hello {
        protocol: 1,
        version: "1".into(),
        name: "x".into(),
        proof: None,
    });
    let frame = [b' '; 16 * 1024];
    let deep = |inner: &str, by: &str| {
        let (open, close) = by.split_once('|').unwrap();
        format!("{}{inner}{}", open.repeat(200), close.repeat(200))
    };
    let deep = format!(
        r#"{{"type":"command","id":1,"command":{}}}"#,
        deep("", r#"{"type":"transaction","commands":[|]}"#)
    );
    let deep = deep.into_bytes();
    for bad in [
        vec![hello],
        vec![FromGuest::Join { workspace: None }],
        vec![FromGuest::Pong { seq: 99 }],
        vec![part(End::Whole, b"{\"type\":\"nothing\"}")],
        vec![part(End::Whole, &[0xff])],
        // Deeper than any message, and one that ends in the middle of itself.
        vec![
            part(End::More, &[b'['; 16 * 1024]),
            part(End::Whole, &[b'['; 16 * 1024]),
        ],
        vec![part(End::Whole, &deep)],
        vec![part(End::Whole, &save[..20])],
        // Longer than any message, in parts.
        vec![part(End::More, &frame); 65],
        // More requests than are ever let wait, and no answer read.
        vec![part(End::Whole, save); 100_000],
    ] {
        let mut joined = l.seat(known.clone());
        assert!(l.seated());
        l.beside("the link to end", async move {
            for frame in bad {
                if joined.say(&frame).await.is_err() {
                    return;
                }
            }
            while joined.hear().await.is_ok() {}
        });
        l.until_nobody_is_seated();
    }

    // One that reads nothing while the show goes on: it is cut off, and nobody waited for it.
    let deaf = l.seat(known.clone());
    let out = |seq| {
        let changes = Vec::new();
        let message = ServerMessage::Runtime { seq, changes };
        openlab_engine::control::Outgoing::doc(DocId(0), message)
    };
    for seq in 0..10_000 {
        l.broadcasts.offer(out(1_000_000 + seq), Some(100));
    }
    l.until_nobody_is_seated();
    drop(deaf);
    assert!(l.r.sounds_on(1));
    let again = l.seat(known);
    assert!(l.seated());
    drop(again);
    l.r.s.shutdown();
}

/// What is allowed is judged once a message is whole and its turn has come: Show Mode, or a right
/// taken away, between its first part and its last counts, and what names no cue or list of this
/// show is refused. Ids used twice are answered twice, and a message that is taken back is
/// none.
#[test]
fn rights_taken_away_in_the_middle_of_a_message_count() {
    let mut l = linked(vec![long(1), long(2)]);
    let joining = l.listener.state().code.unwrap();
    let mut joined = l.seat(Credential::Code(joining));
    let guests = &l.r.s.control().machine().collaboration.guests;
    let key = guests.keys().next().unwrap().clone();
    let give = |l: &mut Linked, rights: CollabRights| {
        let key = key.clone();
        l.r.host(Request::SetGuestRights {
            key,
            rights: rights.into(),
        });
    };
    give(&mut l, CollabRights::ALL);
    let part = |end, text: &str| FromGuest::Part {
        stream: Stream::Ordered,
        end,
        sent: None,
        bytes: text.as_bytes().to_vec(),
    };
    let halves = |command| {
        let text = serde_json::to_string(&edit(RequestId(7), command)).unwrap();
        let (a, b) = text.split_at(text.len() / 2);
        (part(End::More, a), part(End::Whole, b))
    };
    // Says `what`, and gives back the answers it gets to `count` messages.
    let say = |l: &mut Linked, mut joined: Joined, what: Vec<FromGuest>, count: usize| {
        l.beside("answers", async move {
            for frame in &what {
                joined.say(frame).await.unwrap();
            }
            let mut answers = Vec::new();
            while answers.len() < count {
                if let FromHost::Part { bytes, .. } = joined.hear().await.unwrap()
                    && let Ok(ServerMessage::Result { id, outcome }) =
                        serde_json::from_slice(&bytes)
                {
                    assert_eq!(id, RequestId(7));
                    answers.push(code(outcome));
                }
            }
            (joined, answers)
        })
    };
    // A person's next edit is due some time after the last.
    l.r.time.step_ms.store(1, Ordering::Release);
    let mut answers;
    let (first, last) = halves(rename(1, "a"));
    (joined, _) = say(&mut l, joined, vec![first], 0);
    l.r.host(Request::SetShowMode { on: true });
    (joined, answers) = say(&mut l, joined, vec![last], 1);
    assert_eq!(answers, [Err(ErrorCode::ShowModeViewOnly)]);
    l.r.host(Request::SetShowMode { on: false });

    let (first, last) = halves(rename(1, "b"));
    (joined, _) = say(&mut l, joined, vec![first], 0);
    give(&mut l, CONTROL);
    (joined, answers) = say(&mut l, joined, vec![last], 1);
    assert_eq!(answers, [Err(ErrorCode::NeedsEdit)]);
    give(&mut l, CollabRights::ALL);

    let (first, _) = halves(rename(1, "c"));
    let taken_back = part(End::TakenBack, "");
    let whole =
        |message: &ClientMessage| part(End::Whole, &serde_json::to_string(message).unwrap());
    let strange = [
        whole(&edit(RequestId(7), rename(77, "d"))),
        whole(&edit(
            RequestId(7),
            Command::RemoveCueList {
                id: CueListId(uuid::Uuid::from_u128(77)),
            },
        )),
        whole(&ClientMessage::Close {
            id: RequestId(7),
            doc: Some(DocId(0)),
            discard_changes: true,
        }),
    ];
    let all: Vec<_> = [first, taken_back].into_iter().chain(strange).collect();
    (joined, answers) = say(&mut l, joined, all, 3);
    assert!(answers.iter().all(Result::is_err), "{answers:?}");
    assert_eq!(l.r.cue(1).name, "cue 1");

    let (first, _) = halves(rename(1, "e"));
    (joined, _) = say(&mut l, joined, vec![first], 0);
    give(&mut l, CollabRights::NONE);
    let ended = l.beside("the end", async move {
        loop {
            match joined.hear().await {
                Ok(FromHost::Bye(why)) => return why,
                Ok(_) => {}
                Err(e) => panic!("{e}"),
            }
        }
    });
    assert_eq!(ended, Bye::AccessEnded);
    l.r.s.shutdown();
}

/// A rig whose operator is asked before a new computer is let in, as from the start.
fn asking_rig(cues: Vec<Cue>) -> Rig {
    let mut r = rig(cues);
    r.host(Request::SetAskFirst { on: true });
    r
}

impl Rig {
    /// Who the show computer's operator is asked about.
    fn asking(&mut self) -> Vec<String> {
        let Some(ResultData::Collaboration(state)) = self.host(Request::Collaboration) else {
            panic!("no state");
        };
        state.asking.into_iter().map(|a| a.name).collect()
    }

    fn known(&self, n: u8) -> Option<CollabRights> {
        self.s.control().machine().guest_rights(&key(n))
    }

    fn answer_guest(&mut self, n: u8, rights: Option<CollabRights>) -> Result<(), ErrorCode> {
        let id = self.s.request_id();
        let request = Request::AnswerGuest {
            key: key(n),
            rights,
        };
        let replies = self.s.send(ClientMessage::Request { id, request });
        code(outcome(replies.last()))
    }
}

/// A new computer waits until the operator lets it in, with the rights they chose; the show runs
/// on meanwhile. A computer that is known is never asked about, and asking can be switched off.
#[test]
fn a_new_computer_waits_until_it_is_let_in() {
    let mut r = asking_rig(vec![long(1), long(2)]);
    assert_eq!(r.remember(1), Ok(()));
    // The right code alone keeps nothing and asks nobody.
    assert_eq!((r.known(1), r.asking()), (None, vec![]));
    let mut joining = r.wants_in(1, None);
    assert!(joining.asked.try_recv().is_ok());
    assert_eq!(r.asking(), ["Desk 1"]);
    let request = r.s.request_id();
    r.s.send(ClientMessage::Transport {
        id: request,
        action: start_cue(1),
    });
    r.wait(200_000);
    r.s.run(BLOCK * 4);
    assert!(joining.answer.try_recv().is_err() && r.active(1));
    assert_eq!(r.known(1), None);

    assert_eq!(r.answer_guest(1, Some(CONTROL)), Ok(()));
    let Ok(JoinAnswer::Joined(line, feed, _)) = joining.answer.try_recv() else {
        panic!("not let in");
    };
    let next = 0;
    let mut g = Guest { line, feed, next };
    assert_eq!((r.known(1), r.asking()), (Some(CONTROL), vec![]));
    assert_eq!(r.transport(&mut g, start_cue(2)), Ok(()));
    assert_eq!(r.answer_guest(1, None), Err(ErrorCode::NotFound));
    // It left and is back.
    drop(g);
    r.s.tick();
    assert!(matches!(r.ask(1, false), JoinAnswer::Joined(..)));

    // Whoever waits already goes on waiting; the next is let in to watch.
    let _ = r.remember(2);
    let mut waits = r.wants_in(2, None);
    r.host(Request::SetAskFirst { on: false });
    r.s.tick();
    assert!(waits.answer.try_recv().is_err());
    assert_eq!(r.asking(), ["Desk 2"]);
    assert!(matches!(r.ask(3, true), JoinAnswer::Joined(..)));
    assert_eq!(r.known(3), Some(openlab_core::NEW_GUEST_RIGHTS));
}

/// No answer is never a yes, nor is one that comes too late; a computer that is turned away, gives
/// up or runs out of time is not kept, and needs a code to ask again.
#[test]
fn no_answer_is_never_a_yes() {
    let mut r = asking_rig(memos(1));
    let ask = |r: &mut Rig, n: u8| {
        let _ = r.remember(n);
        let joining = r.wants_in(n, None);
        assert_eq!(r.asking(), [format!("Desk {n}")]);
        joining
    };
    let gone = |r: &mut Rig, n: u8| {
        assert_eq!((r.known(n), r.asking()), (None, vec![]));
        assert_eq!(r.answer_guest(n, Some(EDIT)), Err(ErrorCode::NotFound));
        assert_eq!(refusal(r.ask(n, false)), ErrorCode::CodeNeeded);
    };
    // Turned away.
    let mut joining = ask(&mut r, 1);
    assert_eq!(r.answer_guest(1, None), Ok(()));
    let answer = joining.answer.try_recv().unwrap();
    assert_eq!(refusal(answer), ErrorCode::NotLetIn);
    gone(&mut r, 1);
    // Nobody answered.
    let mut joining = ask(&mut r, 2);
    r.wait(299_000);
    r.s.tick();
    assert!(joining.answer.try_recv().is_err());
    r.wait(1_000);
    r.s.tick();
    let answer = joining.answer.try_recv().unwrap();
    assert_eq!(refusal(answer), ErrorCode::NobodyAnswered);
    gone(&mut r, 2);
    // It gave up, or its link dropped.
    drop(ask(&mut r, 3));
    r.s.tick();
    gone(&mut r, 3);
    // Not shared any more.
    let mut joining = ask(&mut r, 4);
    r.host(Request::SetSharing { on: false });
    r.s.tick();
    let answer = joining.answer.try_recv().unwrap();
    assert_eq!(refusal(answer), ErrorCode::NoAccess);
    assert_eq!(r.asking(), Vec::<String>::new());
}

fn select(cues: &[u128]) -> impl Fn(RequestId) -> ClientMessage {
    let cues: Vec<_> = cues.iter().map(|n| id(*n)).collect();
    move |id| ClientMessage::Request {
        id,
        request: Request::SetSelection { cues: cues.clone() },
    }
}

/// Whose selections were told last, as each of `guests` and the show computer's own app are sent
/// them: colour and cues.
type Told = Option<Vec<(u8, Vec<openlab_core::CueId>)>>;

fn told(r: &mut Rig, guests: &[&Guest]) -> Vec<Told> {
    let all = r.s.take_outbound_tagged();
    let last = |sent: &dyn Fn(&openlab_engine::control::Outgoing) -> Option<ServerMessage>| {
        (all.iter().filter_map(sent))
            .filter_map(|m| match m {
                ServerMessage::Selections { people } => {
                    Some(people.into_iter().map(|p| (p.colour, p.cues)).collect())
                }
                _ => None,
            })
            .next_back()
    };
    let mut told: Vec<Told> = guests
        .iter()
        .map(|g| last(&|out| g.feed.broadcast(out)))
        .collect();
    told.push(last(&|out| Some(out.message.clone())));
    told
}

/// The show computer's window says what is selected in it; it is told as long as the window is
/// there.
fn select_here(r: &mut Rig, n: u128) -> tokio::sync::mpsc::UnboundedReceiver<ServerMessage> {
    let (reply, answers) = reply_channel();
    let message = ClientMessage::Request {
        id: r.s.request_id(),
        request: Request::SetSelection { cues: vec![id(n)] },
    };
    r.s.deliver(Inbox::Client { message, reply });
    answers
}

/// What each person has selected is told to all the others, never to themselves; it is no part of
/// the show, holds only cues of it, is not told faster than ten times a second, and goes with the
/// person. A show nobody joined is told nothing.
#[test]
fn everybody_is_told_what_the_others_have_selected() {
    let mut r = rig(memos(3));
    let _window = select_here(&mut r, 1);
    r.wait(1000);
    r.s.tick();
    assert_eq!(told(&mut r, &[]), [None], "nobody is there");

    let mut a = r.join(1, openlab_core::NEW_GUEST_RIGHTS);
    let mut b = r.join(2, openlab_core::NEW_GUEST_RIGHTS);
    r.host(Request::SetShowMode { on: true });
    r.wait(1000);
    r.s.tick();
    told(&mut r, &[]);
    let _window = select_here(&mut r, 1);
    let revision = r.s.control().revision();
    let message = select(&[2, 3, 77]);
    assert_eq!(r.answer_made(&mut a, &message), Ok(()));
    r.wait(100);
    r.s.tick();
    let (own, of_a) = ((0, vec![id(1)]), (1, vec![id(2), id(3)]));
    assert_eq!(
        told(&mut r, &[&a, &b]),
        [
            Some(vec![own.clone()]),
            Some(vec![own.clone(), of_a.clone()]),
            Some(vec![own.clone(), of_a.clone()])
        ],
        "in Show Mode too"
    );
    assert_eq!(r.s.control().revision(), revision);

    // One at a time from each, and no more than ten in a second.
    let mut done = 0;
    for ms in 0..1000 {
        if a.send(select(&[1 + u128::from(ms % 3 == 0)]), None) {
            done += 1;
        }
        r.s.tick();
        a.outputs();
        r.wait(1);
    }
    assert!((9..=12).contains(&done), "{done}");
    r.wait(200);
    r.s.tick();
    told(&mut r, &[]);

    // Too many, or one twice, is no selection.
    let many: Vec<u128> = (1..=201).collect();
    for cues in [&many[..], &[1, 1]] {
        let message = select(cues);
        assert_eq!(r.answer_made(&mut b, &message), Err(ErrorCode::BadRequest));
    }
    // Whoever comes with a snapshot is told; whoever leaves takes theirs along.
    drop(a);
    r.wait(200);
    r.s.tick();
    assert_eq!(
        told(&mut r, &[&b]),
        [Some(vec![own.clone()]), Some(vec![own])]
    );
    drop(b);
    r.wait(200);
    r.s.tick();
    assert_eq!(told(&mut r, &[]), [Some(vec![])]);
}

fn head_to(n: u128) -> TransportAction {
    TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(n)),
    }
}

fn go_on_list() -> TransportAction {
    TransportAction::Go {
        list: list_id(),
        audition: false,
    }
}

/// What a screen shows standing by, and the change that put it there.
type Sight = (Option<openlab_core::CueId>, u64);

/// A GO by somebody whose screen shows all they did before.
fn go_seen(sight: Sight) -> TransportAction {
    go_there(list_id(), sight, 0)
}

fn go_there(list: CueListId, (cue, rev): Sight, pending: u32) -> TransportAction {
    TransportAction::GoSeen {
        list,
        cue,
        rev,
        pending,
        audition: false,
    }
}

impl Rig {
    /// Which of the cues run.
    fn plays(&self, of: std::ops::RangeInclusive<u128>) -> Vec<u128> {
        of.filter(|n| self.active(*n)).collect()
    }

    fn head(&self) -> Option<openlab_core::CueId> {
        self.s.control().engine().playhead(list_id())
    }

    /// What everybody sees stand by who has heard all.
    fn sees(&self) -> Sight {
        self.s.control().engine().head(list_id()).unwrap()
    }

    /// A guest's request, then `goes` GOs before its screen shows anything new; how each was
    /// answered.
    fn then_goes(
        &mut self,
        guest: &mut Guest,
        first: TransportAction,
        goes: usize,
    ) -> Vec<Result<(), ErrorCode>> {
        let seen = self.sees();
        let goes = (1..).take(goes).map(|nr| go_there(list_id(), seen, nr));
        self.then_all(guest, std::iter::once(first).chain(goes))
    }

    fn then_all(
        &mut self,
        guest: &mut Guest,
        actions: impl IntoIterator<Item = TransportAction>,
    ) -> Vec<Result<(), ErrorCode>> {
        let actions = actions.into_iter();
        actions
            .map(|action| self.transport(guest, action))
            .collect()
    }

    /// What a guest sent `ago` milliseconds back is carried out now.
    fn late(&mut self, guest: &mut Guest, action: TransportAction, ago: u64) {
        let sent = self.door.clock().now_ms().checked_sub(ago).unwrap();
        assert!(guest.send(|id| ClientMessage::Transport { id, action }, Some(sent)));
        self.s.tick();
    }
}

/// One that names none starts what stands by as it comes, whoever put the playhead there and
/// however short ago: from a console, a guest, a list's own trigger or its timecode.
#[test]
fn a_go_that_names_no_cue_starts_what_stands_by() {
    let list = || TransportAction::StartList { list: list_id() };
    for (from, second_guest) in [(0, false), (0, true), (1, false), (2, false)] {
        let mut r = rig((1..=6).map(long).collect());
        let mut a = r.join(1, CONTROL);
        let mut b = r.join(2, CONTROL);
        r.late(&mut a, head_to(5), 0);
        match from {
            0 if second_guest => r.late(&mut b, go_on_list(), 0),
            0 => drop(r.s.transport(go_on_list())),
            1 => drop(r.s.transport(list())),
            // Put there once more from here.
            _ => {
                r.s.transport(head_to(5));
                r.s.transport(go_on_list());
            }
        }
        assert_eq!(r.plays(1..=6), [5], "{from} {second_guest}");
        assert_eq!(r.head(), Some(id(6)));
    }
}

/// The cue that stood by before a guest's move goes to another list, and the list is started by
/// its own trigger at once: the playhead is not taken to a cue that is not there.
#[test]
fn a_cue_moved_to_another_list_does_not_take_the_playhead_along() {
    let mut r = rig((1..=5).map(long).collect());
    let other = CueListId(uuid::Uuid::from_u128(77));
    r.host_edit(Command::AddCueList {
        index: 1,
        id: other,
        name: "Other".into(),
    });
    let mut a = r.join(1, CONTROL);
    r.late(&mut a, head_to(4), 0);
    r.host_edit(Command::ReparentCue {
        id: id(1),
        to: Position {
            list: other,
            parent: None,
            index: 0,
        },
    });
    r.s.transport(TransportAction::StartList { list: list_id() });
    assert_eq!(r.plays(1..=5), [4]);
    r.s.transport(go_on_list());
    assert_eq!(r.plays(1..=5), [4, 5]);
}

fn setting(setting: WorkspaceSetting) -> Command {
    Command::SetWorkspaceSetting { setting }
}

/// Settings of the show take Edit, the last edit stays and each person undoes their own; in Show
/// Mode and for who may only watch they are refused.
#[test]
fn a_guest_edits_the_shows_settings_and_undoes_its_own() {
    let mut r = rig(memos(1));
    let mut g = r.join(1, EDIT);
    let mut watches = r.join(2, openlab_core::NEW_GUEST_RIGHTS);
    let panic = |value| setting(WorkspaceSetting::PanicDuration { value });
    let gap = |value| setting(WorkspaceSetting::MinGoInterval { value });
    let now = |r: &Rig| {
        let settings = &r.s.control().workspace().settings;
        (settings.panic_duration, settings.min_go_interval)
    };
    let (fade, wait) = now(&r);
    assert_eq!(r.edit(&mut watches, panic(9.0)), Err(ErrorCode::NeedsEdit));
    assert_eq!(r.edit(&mut g, panic(7.0)), Ok(()));
    r.host_edit(gap(2.0));
    assert_eq!(now(&r), (7.0, 2.0));
    r.wait(100);
    assert_eq!(r.undo(&mut g), Ok(()));
    assert_eq!(now(&r), (fade, 2.0));
    r.host_undo();
    assert_eq!(now(&r), (fade, wait));

    // Both at once: the last one stays, and the other's undo leaves it.
    r.wait(100);
    assert_eq!(r.edit(&mut g, panic(5.0)), Ok(()));
    r.host_edit(panic(6.0));
    r.wait(100);
    assert_eq!(r.undo(&mut g), Ok(()));
    assert_eq!(now(&r).0, 6.0);

    r.host(Request::SetShowMode { on: true });
    r.wait(100);
    let refused = r.edit(&mut g, panic(1.0));
    assert_eq!(refused, Err(ErrorCode::ShowModeViewOnly));
    assert_eq!(now(&r).0, 6.0);
}

/// Nothing a guest does in the settings stops a sound but what would here: a patch in use is not
/// removed, by a command or an undo, and names, limits and new patches leave it alone.
#[test]
fn a_guests_settings_stop_no_sound() {
    let tone = wav(&dc(4 * 48_000, 0.5));
    let mut r = rig(vec![audio(1, &tone, 0), audio(2, &tone, 0)]);
    r.s.settle_media();
    let mut g = r.join(1, EDIT);
    let patch = r.s.control().workspace().patches[0].clone();
    let on = |r: &mut Rig, n, to| {
        let mut kind = r.cue(n).kind.clone();
        if let CueKind::Audio { patch, .. } = &mut kind {
            *patch = to;
        }
        r.host_edit(set(n, CueProperty::Kind { value: kind }));
    };
    on(&mut r, 1, patch.id);
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    assert!(r.sounds_on(1));
    // Whatever it says: that flag is an undo's.
    let remove = |id| Command::RemovePatch {
        id,
        even_if_used: true,
    };
    let mut second = patch.clone();
    second.id = openlab_core::PatchId(uuid::Uuid::from_u128(77));
    let new = second.id;
    for (command, expected) in [
        (
            Command::SetPatchProperty {
                id: patch.id,
                property: openlab_core::PatchProperty::Name { value: "PA".into() },
            },
            Ok(()),
        ),
        (
            setting(WorkspaceSetting::OutputMinDb { value: -80.0 }),
            Ok(()),
        ),
        (remove(patch.id), Err(ErrorCode::CommandRefused)),
        (
            Command::AddPatch {
                index: 1,
                patch: second,
            },
            Ok(()),
        ),
    ] {
        r.wait(100);
        assert_eq!(r.edit(&mut g, command), expected);
        assert!(r.sounds_on(1));
    }
    // It plays where the show computer has a new patch play, which the guest is told by name.
    r.wait(100);
    let request = g.id();
    let asked = ClientMessage::Request {
        id: request,
        request: Request::ListPatchMappings,
    };
    let Outcome::Ok(OkBody {
        data: Some(ResultData::PatchMappings { patches }),
        ..
    }) = r.outcome_of(&mut g, asked)
    else {
        panic!("no list");
    };
    assert_eq!(patches.len(), 2);
    assert!(patches[0].mapping.is_some());

    // The operator puts a cue on the new patch and starts it: the guest's undo leaves it.
    on(&mut r, 2, new);
    r.s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    r.wait(100);
    assert_eq!(r.undo(&mut g), Err(ErrorCode::CommandRefused));
    assert_eq!(r.s.control().workspace().patches.len(), 2);
    assert!(r.sounds_on(1) && r.active(2));
}

/// A guest's undo of a higher limit is refused while a level is above the one before, and the sound
/// stays within the limit the show has; the refused step is done with, and the show computer's own
/// undo still reaches what it did.
#[test]
fn a_guests_undo_puts_no_limit_under_a_level_set_since() {
    let tone = wav(&dc(48_000, 0.1));
    let mut r = rig(vec![audio(1, &tone, 0)]);
    r.s.settle_media();
    let mut g = r.join(1, EDIT);
    let max = |value| setting(WorkspaceSetting::OutputMaxDb { value });
    let patch = r.s.control().workspace().patches[0].id;
    let master = |value| Command::SetPatchProperty {
        id: patch,
        property: openlab_core::PatchProperty::MasterDb { value },
    };
    r.host_edit(max(0.0));
    assert_eq!(r.edit(&mut g, rename(1, "Tone")), Ok(()));
    r.wait(100);
    assert_eq!(r.edit(&mut g, max(12.0)), Ok(()));
    r.host_edit(master(12.0));
    r.wait(100);
    let id = g.id();
    let Outcome::Error(why) = r.outcome_of(&mut g, ClientMessage::Undo { id }) else {
        panic!("not refused");
    };
    assert_eq!(why.code, ErrorCode::CommandRefused);
    assert!(
        why.message.contains("the undo was not done: levels"),
        "{}",
        why.message
    );
    let peak = |r: &mut Rig| {
        let from = r.s.channel(0).len();
        r.s.transport(TransportAction::Start {
            cue: openlab_core::CueId(uuid::Uuid::from_u128(1)),
            audition: false,
        });
        r.s.run(BLOCK * 8);
        let loudest = r.s.channel(0)[from..]
            .iter()
            .fold(0.0f32, |a, b| a.max(b.abs()));
        let limit = r.s.control().workspace().settings.output_max_db;
        assert!(loudest <= 0.1 * 10f32.powf(limit as f32 / 20.0) + 0.001);
        loudest
    };
    assert!((peak(&mut r) - 0.398).abs() < 0.001);
    // The step before it is next.
    r.wait(100);
    assert_eq!(r.undo(&mut g), Ok(()));
    assert_eq!(r.cue(1).name, "cue 1");
    r.host_undo();
    let ws = r.s.control().workspace();
    assert_eq!(
        (ws.patches[0].master_db, ws.settings.output_max_db),
        (0.0, 12.0)
    );
}

/// Passcodes, ports' owners and paths of this computer are in nothing a guest is sent while the
/// settings are edited at both ends, whoever makes the edit.
#[test]
fn no_byte_a_guest_is_sent_of_the_settings_is_a_secret() {
    let mut r = rig(memos(1));
    let mut g = r.join(1, CollabRights::ALL);
    let mut sent = String::new();
    let mut hear = |r: &mut Rig, g: &mut Guest| {
        for out in r.s.take_outbound_tagged() {
            if let Some(message) = g.feed.broadcast(&out) {
                sent += &openlab_core::protocol::encode_server(&message).unwrap();
            }
        }
    };
    r.host_edit(Command::AddOscPasscode {
        index: 0,
        passcode: "86420135".into(),
        rights: CollabRights::ALL,
    });
    hear(&mut r, &mut g);
    let title = Command::RenameWorkspace {
        name: "Tour".into(),
    };
    assert_eq!(r.edit(&mut g, title), Ok(()));
    hear(&mut r, &mut g);
    r.wait(6000);
    let id = g.id();
    let ask = ClientMessage::Request {
        id,
        request: Request::Snapshot,
    };
    assert!(g.line.send(ask, Some(r.door.clock().now_ms())).is_ok());
    for _ in 0..5 {
        r.wait(20);
        r.s.tick();
        for output in g.outputs() {
            if let GuestOutput::Message(message) = output {
                sent += &openlab_core::protocol::encode_server(&message).unwrap();
            }
        }
    }
    assert!(sent.contains("snapshot") && sent.contains("Tour"));
    let folder = r.env.show_dir();
    for secret in ["86420135", folder.to_str().unwrap()] {
        assert!(!sent.contains(secret), "{secret}");
    }
    assert_eq!(
        r.s.control().workspace().settings.osc_access.passcodes[0].passcode,
        "86420135"
    );
}

/// Each is told whose move of the playhead it is: their own as theirs, the show computer's as
/// person 0's, a GO like a move, and an edit's as nobody's.
#[test]
fn everybody_is_told_whose_move_of_the_playhead_it_is() {
    use openlab_core::protocol::{Mover, RuntimeChange};
    let mut r = rig((1..=6).map(long).collect());
    let guests = [r.join(1, CONTROL), r.join(2, CONTROL)];
    let [mut a, b] = guests;
    let told = |r: &mut Rig, a: &Guest, b: &Guest| {
        let all = r.s.take_outbound_tagged();
        let by = |message: Option<ServerMessage>| match message {
            Some(ServerMessage::Runtime { changes, .. }) => {
                changes.into_iter().rev().find_map(|c| match c {
                    RuntimeChange::Playhead { by, .. } => Some(by),
                    _ => None,
                })
            }
            _ => None,
        };
        let last = |feed: Option<&GuestFeed>| {
            let mut all = all.iter().rev();
            all.find_map(|out| {
                by(feed.map_or_else(|| Some(out.message.clone()), |f| f.broadcast(out)))
            })
        };
        [last(None), last(Some(&a.feed)), last(Some(&b.feed))]
    };
    told(&mut r, &a, &b);
    for action in [head_to(3), go_on_list()] {
        r.late(&mut a, action, 0);
        let [host, own, other] = told(&mut r, &a, &b);
        assert_eq!(own, Some(Some(Mover::You)));
        assert!(matches!(host, Some(Some(Mover::Person(id))) if id > 0));
        assert_eq!(other, host);
    }
    for action in [head_to(2), go_on_list()] {
        r.s.transport(action);
        let theirs = Some(Some(Mover::Person(0)));
        assert_eq!(
            told(&mut r, &a, &b),
            [Some(Some(Mover::You)), theirs, theirs]
        );
    }
    r.s.transport(head_to(5));
    told(&mut r, &a, &b);
    r.host_edit(Command::RemoveCue { id: id(5) });
    assert_eq!(told(&mut r, &a, &b), [Some(None); 3]);
}

/// A guest's GO is for the cue it saw stand by, wherever the playhead was put since; the next goes
/// on from there.
#[test]
fn a_go_starts_the_cue_that_was_seen_wherever_the_playhead_was_put_since() {
    let mut r = rig((1..=5).map(long).collect());
    let mut a = r.join(1, CONTROL);
    let seen = r.sees();
    r.late(&mut a, head_to(2), 0);
    r.s.transport(go_seen(seen));
    r.s.transport(go_on_list());
    assert_eq!(r.plays(1..=5), [1, 2]);
    let seen = r.sees();
    r.s.transport(head_to(5));
    r.late(&mut a, go_seen(seen), 0);
    assert_eq!((r.plays(1..=5), r.head()), (vec![1, 2, 3], Some(id(4))));
}

/// One presses GO and moves the playhead by hand, while another's GO for the same cue is on its
/// way → it starts once, though a second trigger would stop it, and the other is told. So it is
/// where it was stopped since, and however often the playhead moved.
#[test]
fn a_go_for_a_cue_started_since_it_was_seen_starts_nothing() {
    let started = Err(ErrorCode::AlreadyStarted);
    let mut cues: Vec<Cue> = (1..=6).map(long).collect();
    cues[0].second_trigger = SecondTrigger::HardStop;
    let mut r = rig(cues);
    let mut a = r.join(1, CONTROL);
    let seen = r.sees();
    r.s.transport(go_seen(seen));
    assert_eq!(r.transport(&mut a, go_seen(seen)), started);
    r.s.transport(head_to(4));
    assert_eq!(r.transport(&mut a, go_seen(seen)), started);
    assert_eq!((r.plays(1..=6), r.head()), (vec![1], Some(id(4))));
    r.s.transport(TransportAction::StopAll);
    assert_eq!(r.transport(&mut a, go_seen(seen)), started);
    r.s.transport(head_to(1));
    assert_eq!(
        r.transport(&mut a, go_seen(seen)),
        started,
        "it does not know"
    );
    assert_eq!(r.plays(1..=6), [0u128; 0]);
}

/// Somebody puts the playhead back on a cue that was started, and the other saw that → GO starts
/// it again. A GO from a console names its cue as it likes, however often.
#[test]
fn a_go_for_a_cue_gone_back_to_on_purpose_starts_it_again() {
    let mut r = rig((1..=6).map(long).collect());
    let mut a = r.join(1, CONTROL);
    r.s.transport(go_seen(r.sees()));
    r.s.transport(TransportAction::StopAll);
    r.s.transport(head_to(1));
    let seen = r.sees();
    assert_eq!(r.transport(&mut a, go_seen(seen)), Ok(()));
    assert_eq!(r.plays(1..=6), [1]);
    for _ in 0..2 {
        r.s.transport(TransportAction::StopAll);
        r.s.transport(TransportAction::GoFrom {
            list: list_id(),
            cue: id(1),
            audition: false,
        });
        assert_eq!((r.plays(1..=6), r.head()), (vec![1], Some(id(2))));
    }
}

/// A guest presses GO twice, and somebody moves the playhead by hand between the two → the second
/// starts the cue after the first, not the one put there.
#[test]
fn the_second_of_two_gos_is_for_what_stood_by_after_the_first() {
    let mut r = rig((1..=6).map(long).collect());
    let mut b = r.join(1, CONTROL);
    let mut c = r.join(2, CONTROL);
    let seen = r.sees();
    assert_eq!(r.transport(&mut b, go_seen(seen)), Ok(()));
    r.late(&mut c, head_to(5), 0);
    let again = go_there(list_id(), seen, 1);
    // Another's two are for what that one did.
    assert_eq!(
        r.transport(&mut c, go_there(list_id(), r.sees(), 1)),
        Ok(())
    );
    assert_eq!(r.transport(&mut b, again), Ok(()));
    assert_eq!((r.plays(1..=6), r.head()), (vec![1, 2, 5], Some(id(3))));
    // Who does not say that something of theirs is on its way cannot know of it.
    assert_eq!(r.transport(&mut b, go_seen(seen)), OUTDATED);
}

const OUTDATED: Result<(), ErrorCode> = Err(ErrorCode::GoOutdated);

/// A GO right after another that is refused, for somebody pressed GO for that cue first or it came
/// too late, is refused too, and so is the one after: nobody there has seen what stands by by
/// then. Once that was told a GO is for what is seen again.
#[test]
fn gos_after_a_refused_one_start_nothing() {
    let mut r = rig((1..=6).map(long).collect());
    let mut b = r.join(1, CONTROL);
    let (seen, on) = (r.sees(), list_id());
    r.s.transport(go_seen(seen));
    r.s.transport(head_to(5));
    let started = Err(ErrorCode::AlreadyStarted);
    let goes = [0, 1, 2].map(|pending| go_there(on, seen, pending));
    assert_eq!(r.then_all(&mut b, goes), [started, OUTDATED, OUTDATED]);
    assert_eq!((r.plays(1..=6), r.head()), (vec![1], Some(id(5))));
    assert_eq!(r.transport(&mut b, go_seen(r.sees())), Ok(()));
    assert_eq!(r.plays(1..=6), [1, 5]);
    // One refused that was heard of says nothing of what was pressed after it.
    r.s.transport(head_to(4));
    let (sight, stop) = (r.sees(), TransportAction::StopPreview { cue: None });
    r.s.transport(go_seen(sight));
    r.s.transport(head_to(4));
    assert_eq!(r.transport(&mut b, go_seen(sight)), started);
    assert_eq!(r.then_goes(&mut b, stop, 1), [Ok(()); 2]);

    r.s.transport(head_to(2));
    let seen = r.sees();
    r.wait(2_000);
    r.late(&mut b, go_seen(seen), 1_500);
    assert_eq!(r.transport(&mut b, go_there(on, seen, 1)), OUTDATED);
    // A click names its cue, whatever was before.
    assert_eq!(r.then_goes(&mut b, head_to(3), 1), [Ok(()); 2]);
    assert_eq!(r.plays(1..=6), [1, 3, 4, 5]);
}

/// A GO right after a move to a cue or a reset is for that cue, wherever the playhead was; right
/// after a step from wherever it was or a GO that says nothing it starts nothing.
#[test]
fn a_go_is_for_what_the_request_before_it_left_if_that_was_certain() {
    let list = list_id();
    let mut r = rig((1..=6).map(long).collect());
    let mut b = r.join(1, CONTROL);
    for blind in [
        TransportAction::PlayheadNext { list },
        TransportAction::PlayheadPreviousSequence { list },
        TransportAction::StartList { list },
        go_on_list(),
    ] {
        r.s.transport(TransportAction::StopAll);
        r.s.transport(head_to(2));
        let answers = r.then_goes(&mut b, blind.clone(), 1);
        assert_eq!(answers, [Ok(()), OUTDATED], "{blind:?}");
        assert!(!r.active(3), "{blind:?}");
    }
    r.s.transport(TransportAction::StopAll);
    // It stands there already, by somebody's hand the guest has not seen.
    let seen = r.sees();
    r.s.transport(head_to(3));
    let goes = [go_there(list, seen, 1), go_there(list, seen, 2)];
    let answers = r.then_all(&mut b, std::iter::once(head_to(3)).chain(goes));
    assert_eq!(answers, [Ok(()); 3]);
    assert_eq!((r.plays(1..=6), r.head()), (vec![3, 4], Some(id(5))));
    let answers = r.then_goes(&mut b, TransportAction::ResetAll, 1);
    assert_eq!(answers, [Ok(()); 2]);
    assert_eq!((r.plays(1..=6), r.head()), (vec![1], Some(id(2))));
    // The cue clicked is gone.
    let answers = r.then_goes(&mut b, head_to(99), 1);
    assert_eq!(answers, [Ok(()), OUTDATED]);
    assert_eq!(r.plays(1..=6), [1]);
}

/// Requests that did nothing to the playhead change nothing: a GO after one held off, once that is
/// over, after a stop, after a cue that plays, is for the cue seen, or left by a GO before.
#[test]
fn a_go_after_requests_that_moved_nothing_is_for_the_cue_seen() {
    let mut r = rig((1..=6).map(long).collect());
    let mut b = r.join(1, CONTROL);
    let (seen, on) = (r.sees(), list_id());
    let again = |pending| go_there(on, seen, pending);
    let start = TransportAction::Start {
        cue: id(6),
        audition: false,
    };
    let keys = [start, again(1), TransportAction::PANIC, again(3)];
    assert_eq!(r.then_all(&mut b, keys), [Ok(()); 4]);
    assert_eq!(r.head(), Some(id(3)));
    assert!(r.active(2));

    r.s.transport(TransportAction::HardStopAll);
    let setting = WorkspaceSetting::MinGoInterval { value: 0.5 };
    r.host_edit(Command::SetWorkspaceSetting { setting });
    r.s.run(48_000);
    r.s.transport(go_seen(r.sees()));
    let on_four = go_there(on, r.sees(), 1);
    assert_eq!(r.transport(&mut b, on_four.clone()), Ok(()));
    assert!(!r.active(4), "held off");
    r.s.run(48_000);
    assert_eq!(r.transport(&mut b, on_four), Ok(()));
    assert_eq!(r.plays(1..=6), [3, 4]);
}

/// A GoTo cue moves the playhead for who started it, whatever way that went: by its own start, by
/// a Start cue a Target cue aimed at it, by a GO in another list. A GO right after is for the cue
/// it went to. One that waits first has moved nothing yet.
#[test]
fn a_go_after_a_goto_cue_is_for_its_target_however_that_was_started() {
    let other = CueListId(uuid::Uuid::from_u128(77));
    let to = |n| CueKind::GoTo {
        target: Some(id(n)),
    };
    let mut waits = cue(24, to(5));
    waits.pre_wait = 1.0;
    let mut cues: Vec<Cue> = (1..=5).map(long).collect();
    cues.extend([
        cue(6, to(4)),
        cue(
            7,
            CueKind::Start {
                target: Some(id(5)),
            },
        ),
        cue(
            8,
            CueKind::Target {
                target: Some(id(7)),
                new_target: Some(id(6)),
            },
        ),
    ]);
    let there: Vec<Cue> = vec![cue(21, to(3)), long(22), long(23), waits];
    for (start, expected) in [(6, 4), (7, 4), (24, 1)] {
        let mut r = rig(cues.clone());
        r.host_edit(Command::AddCueList {
            index: 1,
            id: other,
            name: "Other".into(),
        });
        for (index, cue) in there.clone().into_iter().enumerate() {
            let at = Position {
                list: other,
                parent: None,
                index,
            };
            r.host_edit(Command::AddCue {
                at,
                cue,
                auto_number: true,
            });
        }
        let one = |n| TransportAction::Start {
            cue: id(n),
            audition: false,
        };
        r.s.transport(one(8));
        r.s.transport(head_to(1));
        let mut b = r.join(1, CONTROL);
        assert_eq!(r.then_goes(&mut b, one(start), 1), [Ok(()); 2], "{start}");
        assert_eq!(r.plays(1..=5), [expected], "{start}");
        if start != 24 {
            continue;
        }
        // The other list's GO moves this one's playhead.
        r.s.transport(TransportAction::HardStopAll);
        let here = r.sees();
        let sight = r.s.control().engine().head(other).unwrap();
        let goes = [go_there(other, sight, 0), go_there(list_id(), here, 1)];
        assert_eq!(r.then_all(&mut b, goes), [Ok(()); 2]);
        assert_eq!(r.plays(1..=5), [3]);
    }
}

/// A group that is entered: a second GO for it is one for the group, not for the cue inside the
/// playhead has gone to. A cue deleted cannot be gone to, one brought back by undo is as before. A
/// GO held off was for nothing.
#[test]
fn a_second_go_for_a_group_a_cue_brought_back_and_one_held_off() {
    let started = Err(ErrorCode::AlreadyStarted);
    let group = cue(
        1,
        CueKind::Group {
            crossfade: Default::default(),
            mode: GroupMode::StartFirstAndEnter,
            children: vec![long(11), long(12)],
        },
    );
    let mut r = rig(vec![group, long(2), long(3), long(4)]);
    let mut a = r.join(1, CONTROL);
    let on_group = r.sees();
    r.s.transport(go_seen(on_group));
    assert_eq!(r.head(), Some(id(12)));
    assert_eq!(r.transport(&mut a, go_seen(on_group)), started);
    assert!(!r.active(12));
    let inside = r.sees();
    assert_eq!(r.transport(&mut a, go_seen(inside)), Ok(()));
    assert!(r.active(12));

    r.s.transport(head_to(2));
    let on_two = r.sees();
    r.host_edit(Command::RemoveCue { id: id(2) });
    let gone = Err(ErrorCode::GoOutdated);
    assert_eq!(r.transport(&mut a, go_seen(on_two)), gone);
    r.host_undo();
    assert_eq!(r.transport(&mut a, go_seen(on_two)), Ok(()));
    assert!(r.active(2) && !r.active(3));

    let setting = WorkspaceSetting::MinGoInterval { value: 0.5 };
    r.host_edit(Command::SetWorkspaceSetting { setting });
    r.s.run(48_000);
    r.s.transport(go_seen(r.sees()));
    let on_four = r.sees();
    r.s.transport(go_seen(on_four));
    assert_eq!((r.active(4), r.head()), (false, Some(id(4))), "held off");
    r.s.run(48_000);
    assert_eq!(r.transport(&mut a, go_seen(on_four)), Ok(()));
    assert!(r.active(4));
}

/// A GO beside the show and one in it are not for the same thing.
#[test]
fn an_auditions_go_and_the_shows_are_counted_apart() {
    let mut r = rig((1..=4).map(long).collect());
    let mut a = r.join(1, CONTROL);
    let seen = r.sees();
    let (cue, rev) = seen;
    let tries = TransportAction::GoSeen {
        list: list_id(),
        cue,
        rev,
        pending: 0,
        audition: true,
    };
    r.s.transport(tries.clone());
    assert_eq!(r.head(), Some(id(2)));
    assert_eq!(r.transport(&mut a, tries), Err(ErrorCode::AlreadyStarted));
    assert_eq!(r.transport(&mut a, go_seen(seen)), Ok(()));
    assert!(r.active(1), "in the show it was not started yet");
}

/// Edits of the settings and their undos, done, refused or given up, are no presses: a GO counts
/// back over them to the presses it does not know the end of, and is for what those left.
#[test]
fn edits_and_undos_between_two_gos_do_not_count_for_the_second() {
    let mut r = rig((1..=6).map(long).collect());
    let mut a = r.join(1, CollabRights::ALL);
    let panic = |value| setting(WorkspaceSetting::PanicDuration { value });
    let max = |value| setting(WorkspaceSetting::OutputMaxDb { value });
    let patch = r.s.control().workspace().patches[0].id;
    let seen = r.sees();
    assert_eq!(r.transport(&mut a, go_seen(seen)), Ok(()));
    assert_eq!(r.edit(&mut a, panic(7.0)), Ok(()));
    assert_eq!(r.undo(&mut a), Ok(()));
    r.host_edit(max(0.0));
    r.wait(100);
    assert_eq!(r.edit(&mut a, max(12.0)), Ok(()));
    r.host_edit(Command::SetPatchProperty {
        id: patch,
        property: openlab_core::PatchProperty::MasterDb { value: 12.0 },
    });
    r.wait(100);
    assert_eq!(r.undo(&mut a), Err(ErrorCode::CommandRefused));
    // Somebody else moves the playhead: the second GO is still for the cue after the first.
    r.s.transport(head_to(5));
    let list = list_id();
    assert_eq!(r.transport(&mut a, go_there(list, seen, 1)), Ok(()));
    assert_eq!((r.plays(1..=6), r.head()), (vec![1, 2], Some(id(3))));
    // Nor does one hide that a press before it is known.
    assert_eq!(r.edit(&mut a, panic(8.0)), Ok(()));
    let seen = r.sees();
    assert_eq!(r.transport(&mut a, go_seen(seen)), Ok(()));
    assert_eq!(r.plays(1..=6), [1, 2, 3]);
}
