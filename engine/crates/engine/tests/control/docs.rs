// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Documents through the control loop on the offline driver (NFR-04, NFR-05, NFR-06,
//! WS-02, WS-03, WS-06, WS-07, WS-08): new, open, open-recovery, close, save, save-as, autosave
//! and recovery, with a virtual wall clock and the persistence layer on a temp folder.
//!
//! Most tests follow one workspace through its life: `request` closes the docs open before one
//! that `new`, `open` or `open_recovery` opened, so the accessors of `control()` (the first
//! doc's) show it, and hands its snapshot back in front of its result as a connection bound to
//! it would get it.

use crate::show;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use crate::common::{Env, env, names, set_mtime};
use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, ErrorCode, LogLevel, OkBody, Outcome, RecoveryChoice, Request, RequestId,
    ResultData, ServerMessage, Snapshot, Standby, StandbyHead, TransportAction, WireCueState,
    WireProblem, WireWarning,
};
use openlab_core::{
    Command, CrossfadeSide, CueKind, CueProperty, CurvePoint, CurveShape, CurveType, GroupMode,
    MediaRef, PlaylistCrossfade, Workspace, load_show, save_show,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{DocHook, DocSource, Inbox, ManualClock, SaveHook, reply_channel};
use openlab_engine::persist::{JobKind, write_recovery};

const T0: i64 = 1_700_000_000_000;

/// Releases a writer held in a test hook when dropped, so a failing assertion does not turn
/// into a hang in the writer's `Drop` (declare it after the rig: it drops first).
struct Unblock(mpsc::Sender<()>);

impl Drop for Unblock {
    fn drop(&mut self) {
        for _ in 0..16 {
            let _ = self.0.send(());
        }
    }
}

struct Rig {
    s: OfflineShow,
    env: Env,
    /// The wall clock: backup names and the times written to files.
    clock: ManualClock,
    /// The monotonic clock: autosave pacing and the watchdogs.
    time: ProbeTime,
}

impl Rig {
    /// Time passes: both clocks move on together.
    fn advance(&self, ms: u64) {
        self.clock.advance(i64::try_from(ms).unwrap());
        self.time.advance(std::time::Duration::from_millis(ms));
    }
}

fn rig_with(ws: Workspace, show_path: Option<PathBuf>, hook: Option<SaveHook>) -> Rig {
    rig_tweak(ws, |c| {
        c.show_path = show_path;
        c.save_hook = hook;
    })
}

fn rig_tweak(
    ws: Workspace,
    tweak: impl FnOnce(&mut openlab_engine::control::ControlConfig),
) -> Rig {
    let env = env();
    let clock = ManualClock::new(T0);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.app_dirs = Some(env.dirs.clone());
    c.clock = clock.clock();
    c.stall_clock = time.clock();
    c.autosave_clock = time.clock();
    tweak(&mut c);
    let mut s = show_with(ws, c);
    // Shows near the size limit are written and probed here: under the sanitizers a wait takes
    // 45 s and more, past the driver's own limit.
    s.set_settle_timeout(std::time::Duration::from_secs(180));
    Rig {
        s,
        env,
        clock,
        time,
    }
}

fn rig(ws: Workspace) -> Rig {
    rig_with(ws, None, None)
}

/// A rig whose workspace is the show saved at `<env>/show/My Show.openlab`.
fn saved_rig(ws: Workspace) -> Rig {
    let mut r = rig(ws);
    let path = r.env.show_path();
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    r
}

fn request(s: &mut OfflineShow, request: Request) -> Vec<ServerMessage> {
    let id = s.request_id();
    let mut replies = s.send(ClientMessage::Request { id, request });
    assert_eq!(s.stalls(), 0, "a worker did not answer in time");
    let opened = replies.iter().find_map(|m| match m {
        ServerMessage::Result {
            outcome:
                Outcome::Ok(OkBody {
                    data: Some(ResultData::Opened { doc }),
                    ..
                }),
            ..
        } => Some(*doc),
        _ => None,
    });
    if let Some(doc) = opened {
        for other in s.control().doc_ids() {
            if other != doc {
                s.close_doc(other, true).unwrap();
            }
        }
        let snapshot = Box::new(s.control().doc(doc).unwrap().snapshot());
        replies.insert(0, ServerMessage::Snapshot { snapshot });
    }
    replies
}

fn outcome(msgs: &[ServerMessage]) -> &Outcome {
    msgs.iter()
        .find_map(|m| match m {
            ServerMessage::Result { outcome, .. } => Some(outcome),
            _ => None,
        })
        .expect("no result")
}

fn ok_result(msgs: &[ServerMessage]) -> Option<u64> {
    match outcome(msgs) {
        Outcome::Ok(ok) => ok.revision,
        Outcome::Error(e) => panic!("{e:?}"),
    }
}

fn error_code(msgs: &[ServerMessage]) -> ErrorCode {
    match outcome(msgs) {
        Outcome::Error(e) => e.code,
        Outcome::Ok(ok) => panic!("{ok:?}"),
    }
}

fn data(msgs: &[ServerMessage]) -> ResultData {
    match outcome(msgs) {
        Outcome::Ok(ok) => ok.data.clone().expect("no data"),
        Outcome::Error(e) => panic!("{e:?}"),
    }
}

fn snapshot(msgs: &[ServerMessage]) -> &Snapshot {
    msgs.iter()
        .find_map(|m| match m {
            ServerMessage::Snapshot { snapshot } => Some(&**snapshot),
            _ => None,
        })
        .expect("no snapshot")
}

fn rename(s: &mut OfflineShow, n: u128, name: &str) {
    let id = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id,
        command: Box::new(Command::SetCueProperty {
            id: show::id(n),
            property: CueProperty::Name { value: name.into() },
        }),
        coalesce: None,
    });
    ok_result(&replies);
}

fn write_show(path: &Path, ws: &Workspace) {
    fs::write(path, save_show(ws).unwrap()).unwrap();
}

/// A workspace of memos, with an id of its name's: shows of other names can be open together
/// (one with the id of an open one opens as a copy, with a fresh id).
fn memo_ws(name: &str, cues: &[u128]) -> Workspace {
    let mut ws = workspace(cues.iter().map(|&n| cue(n, CueKind::Memo)).collect());
    ws.name = name.into();
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u128, |h, b| {
        (h ^ u128::from(b)).wrapping_mul(0x1b3)
    });
    ws.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(hash));
    ws
}

fn cue_name(s: &OfflineShow, n: u128) -> String {
    s.control()
        .workspace()
        .find_cue(id(n))
        .unwrap()
        .name
        .clone()
}

fn open(path: &Path) -> Request {
    Request::Open {
        path: path.to_string_lossy().into_owned(),
        recovery: None,
        standby: None,
    }
}

/// A playlist's crossfade is in the file and comes back with the show; a time or ends a file
/// may not hold open with a warning each and safe values.
#[test]
fn save_reopen_import() {
    let side = |kind, t, v, start, end| CrossfadeSide {
        shape: CurveShape {
            kind,
            points: vec![CurvePoint { t, v }],
            ..CurveShape::default()
        },
        start,
        end,
    };
    let crossfade = PlaylistCrossfade {
        on: true,
        duration: 5.0,
        fade_out: side(CurveType::Linear, 0.5, 0.4, 0.25, 0.75),
        fade_in: side(CurveType::Custom, 0.625, 0.2, 0.0, 0.8),
    };
    let mut ws = memo_ws("one", &[1]);
    ws.cue_lists[0].cues.push(cue(
        2,
        CueKind::Group {
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            crossfade: Box::new(crossfade.clone()),
            children: vec![],
        },
    ));
    let mut r = saved_rig(ws);
    let path = r.env.show_path();
    let of = |s: &OfflineShow| match &s.control().workspace().find_cue(id(2)).unwrap().kind {
        CueKind::Group { crossfade, .. } => (**crossfade).clone(),
        other => panic!("{other:?}"),
    };
    // The repairs a reopened show reports.
    let reopen = |r: &mut Rig| -> usize {
        let replies = request(&mut r.s, open(&path));
        ok_result(&replies);
        (snapshot(&replies).warnings.iter())
            .filter(|w| matches!(w, WireWarning::Notice { code, .. } if code == "load_repair"))
            .count()
    };
    ok_result(&request(&mut r.s, Request::New {}));
    assert_eq!(reopen(&mut r), 0);
    assert_eq!(of(&r.s), crossfade);

    let mut file: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let held = &mut file["workspace"]["cue_lists"][0]["cues"][1]["kind"]["crossfade"];
    held["duration"] = serde_json::json!(-2.0);
    held["fade_out"]["start"] = serde_json::json!(0.9);
    ok_result(&request(&mut r.s, Request::New {}));
    fs::write(&path, file.to_string()).unwrap();
    assert_eq!(reopen(&mut r), 2);
    let safe = of(&r.s);
    assert_eq!((safe.on, safe.duration), (true, 0.0));
    assert_eq!((safe.fade_out.start, safe.fade_out.end), (0.0, 1.0));
    assert_eq!(safe.fade_in, crossfade.fade_in);
}

#[test]
fn new_save_as_and_open_round_trip_through_the_protocol() {
    let mut r = rig(memo_ws("one", &[1, 2]));
    let a = r.env.show_dir().join("a.openlab");
    let b = r.env.show_dir().join("b.openlab");

    // Save As: a file on disk, the document message says where and clean, the workspace is
    // bound to the path.
    r.s.take_outbound();
    let replies = request(
        &mut r.s,
        Request::SaveAs {
            path: a.to_string_lossy().into_owned(),
        },
    );
    ok_result(&replies);
    let document =
        r.s.take_outbound()
            .into_iter()
            .find_map(|m| match m {
                ServerMessage::Document { document } => Some(document),
                _ => None,
            })
            .expect("a document message");
    assert_eq!(document.path.as_deref(), Some(a.to_str().unwrap()));
    assert!(!document.dirty);
    assert_eq!(
        load_show(&fs::read_to_string(&a).unwrap())
            .unwrap()
            .workspace
            .name,
        "one"
    );

    // An edit makes it dirty; Save writes it; the file holds it.
    rename(&mut r.s, 1, "edited");
    assert!(r.s.control().is_unsaved());
    ok_result(&request(&mut r.s, Request::Save));
    assert!(!r.s.control().is_unsaved());
    let saved = load_show(&fs::read_to_string(&a).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(saved.find_cue(id(1)).unwrap().name, "edited");

    // New: an empty untitled workspace, never saved (Save has no path).
    let replies = request(&mut r.s, Request::New {});
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.document.path, None);
    assert!(!snap.document.dirty);
    assert_eq!(snap.workspace.cue_lists.len(), 1);
    assert!(snap.workspace.cue_lists[0].cues.is_empty());
    assert_ne!(snap.workspace.id, saved.id);
    // QLab's default OSC access: nothing without a passcode, one 4-digit passcode with
    // all rights (the digits are random).
    let access = &snap.workspace.settings.osc_access;
    assert_eq!(access.no_passcode, openlab_core::OscRights::NONE);
    assert_eq!(access.passcodes.len(), 1);
    assert_eq!(access.passcodes[0].rights, openlab_core::OscRights::ALL);
    assert!(
        access.passcodes[0].passcode.len() == 4
            && access.passcodes[0]
                .passcode
                .bytes()
                .all(|b| b.is_ascii_digit())
    );
    assert_eq!(
        error_code(&request(&mut r.s, Request::Save)),
        ErrorCode::NoWorkspace
    );

    // Save As the new one, then Open the first show again.
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: b.to_string_lossy().into_owned(),
        },
    ));
    let replies = request(&mut r.s, open(&a));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.workspace.id, saved.id);
    assert_eq!(snap.document.path.as_deref(), Some(a.to_str().unwrap()));
    assert_eq!(r.s.control().show_path(), Some(a.as_path()));
}

#[test]
fn open_errors_are_clear_and_change_nothing() {
    let mut r = rig(memo_ws("keep", &[1]));
    let before = r.s.control().revision();
    let missing = r.env.show_dir().join("nope.openlab");
    assert_eq!(
        error_code(&request(&mut r.s, open(&missing))),
        ErrorCode::NotFound
    );
    let garbage = r.env.show_dir().join("bad.openlab");
    fs::write(&garbage, "{ this is not a show").unwrap();
    assert_eq!(
        error_code(&request(&mut r.s, open(&garbage))),
        ErrorCode::BadShowFile
    );
    let binary = r.env.show_dir().join("bin.openlab");
    fs::write(&binary, [0xff, 0xfe, 0x00, 0x80]).unwrap();
    assert_eq!(
        error_code(&request(&mut r.s, open(&binary))),
        ErrorCode::BadShowFile
    );
    assert_eq!(r.s.control().revision(), before);
    assert_eq!(r.s.control().workspace().name, "keep");
}

#[test]
fn opening_a_show_from_a_newer_openlab_answers_its_own_code() {
    let mut r = rig(memo_ws("keep", &[1]));
    let newer = r.env.show_dir().join("newer.openlab");
    fs::write(
        &newer,
        format!(
            r#"{{"format_version": {}}}"#,
            openlab_core::FORMAT_VERSION + 1
        ),
    )
    .unwrap();
    assert_eq!(
        error_code(&request(&mut r.s, open(&newer))),
        ErrorCode::ShowFileTooNew
    );
    assert_eq!(r.s.control().workspace().name, "keep");
}

/// A show with more repairs than the Warnings list holds: the list shows the first ones and a
/// line saying how many more, and the show log has every repair, one plain line each, naming
/// its cue. A gone target is the Fade's own problem, so the list does not repeat it as a repair.
#[test]
fn every_repair_on_opening_is_logged_and_a_cue_problem_is_not_listed_twice() {
    let mut r = rig(memo_ws("keep", &[1]));
    let mut ws = memo_ws("many", &(1..=52).collect::<Vec<_>>());
    for cue in &mut ws.cue_lists[0].cues {
        cue.pre_wait = -1.0;
    }
    ws.cue_lists[0].cues.push(cue(
        60,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(99)),
            duration: 1.0,
            curve: openlab_core::FadeCueCurve::like(openlab_core::FadeCurve::Linear),
            levels: openlab_core::FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(-10.0),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: false,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    ));
    let path = r.env.show_dir().join("many.openlab");
    fs::write(&path, save_show(&ws).unwrap()).unwrap();
    let replies = request(&mut r.s, open(&path));
    ok_result(&replies);
    let repairs: Vec<String> = snapshot(&replies)
        .warnings
        .iter()
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } if code == "load_repair" => {
                Some(message.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(repairs.len(), 51, "{repairs:?}");
    assert_eq!(
        repairs.last().map(String::as_str),
        Some("2 more problems were found in this workspace's file; see the log")
    );
    assert!(!repairs.iter().any(|m| m.contains("target")), "{repairs:?}");
    let logged: Vec<_> =
        r.s.control()
            .show_log()
            .tail(500)
            .into_iter()
            .filter(|e| e.level == LogLevel::Info && e.message.contains("on opening"))
            .collect();
    assert_eq!(logged.len(), 53, "{logged:?}");
    let first = &logged[0];
    assert_eq!(first.cue, Some(id(1)));
    assert!(
        first.message.ends_with(
            "on opening, cue 1 \"cue 1\": its pre-wait was outside the allowed range, so it was set \
             to the nearest allowed time"
        ),
        "{}",
        first.message
    );
    assert!(
        logged
            .iter()
            .any(|e| e.cue == Some(id(60)) && e.message.contains("its target no longer exists")),
        "{logged:?}"
    );
}

#[test]
fn discarding_edits_removes_their_autosave_so_it_is_not_offered_later() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(31_000);
    r.s.settle_docs();
    let recovery = r.env.dirs.recovery_dir();
    assert_eq!(names(&recovery).len(), 1, "autosaved");
    // Closing it refuses while it has unsaved edits, then discards them on request.
    let close = |r: &mut Rig, discard_changes| {
        let id = r.s.request_id();
        r.s.send(ClientMessage::Close {
            id,
            doc: None,
            discard_changes,
        })
    };
    assert_eq!(error_code(&close(&mut r, false)), ErrorCode::UnsavedChanges);
    assert_eq!(names(&recovery).len(), 1, "kept while refused");
    ok_result(&close(&mut r, true));
    assert!(r.s.control().doc_ids().is_empty());
    r.s.settle_docs();
    // The worker removes it asynchronously: wait for it through the inbox-free path.
    crate::show::spin::spin_until("the recovery file to be removed", || {
        names(&recovery).is_empty()
    });
    assert!(names(&recovery).is_empty(), "{:?}", names(&recovery));
    // Opening the show now offers nothing.
    let replies = request(&mut r.s, open(&path));
    ok_result(&replies);
}

#[test]
fn save_runs_on_the_writer_thread_and_the_control_loop_is_not_held_up() {
    let (entered_tx, entered) = mpsc::channel::<String>();
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release));
    let entered_tx = Mutex::new(entered_tx);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save {
            let name = thread::current().name().unwrap_or("").to_owned();
            let _ = entered_tx.lock().unwrap().send(name);
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_with(memo_ws("one", &[1]), None, Some(hook));
    let path = r.env.show_path();
    let (tx, mut rx) = reply_channel();
    let id = r.s.request_id();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id,
            request: Request::SaveAs {
                path: path.to_string_lossy().into_owned(),
            },
        },
        reply: tx,
    });
    // The writer is inside the job, blocked; the control loop answers other messages and
    // reports the save as still in progress.
    let name = entered.recv().unwrap();
    assert_eq!(name, "openlab-writer");
    assert_ne!(Some(name.as_str()), thread::current().name());
    // (Delivered, not sent: `send` would wait for the blocked writer.)
    let (etx, mut erx) = reply_channel();
    let eid = r.s.request_id();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Command {
            id: eid,
            command: Box::new(Command::SetCueProperty {
                id: show::id(1),
                property: CueProperty::Name {
                    value: "while saving".into(),
                },
            }),
            coalesce: None,
        },
        reply: etx,
    });
    assert!(
        matches!(
            erx.try_recv().unwrap(),
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        ),
        "an edit is answered at once"
    );
    r.s.tick();
    assert!(
        rx.try_recv().is_err(),
        "no answer before the file is written"
    );
    assert!(r.s.control().docs_busy() > 0);
    assert!(
        !path.exists(),
        "the file appears only when the save completes"
    );
    release_tx.send(()).unwrap();
    r.s.settle_docs();
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    ));
    // The edit made while saving is not in the file: still dirty.
    assert!(r.s.control().is_unsaved());
    let on_disk = load_show(&fs::read_to_string(&path).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(on_disk.find_cue(id_of(1)).unwrap().name, "cue 1");
    assert_eq!(names(&r.env.show_dir()), vec!["My Show.openlab".to_owned()]);
}

fn id_of(n: u128) -> openlab_core::CueId {
    id(n)
}

#[test]
fn saves_queued_behind_a_busy_writer_are_all_answered() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release));
    let entered_tx = Mutex::new(entered_tx);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_with(memo_ws("one", &[1]), None, Some(hook));
    let path = r.env.show_path();
    let mut channels = Vec::new();
    // The first save is running (blocked); two more arrive for the same file: the newer
    // replaces the older, and both requests are answered when it is written.
    for n in 0..3 {
        if n == 1 {
            entered.recv().unwrap();
        }
        let (tx, rx) = reply_channel();
        let id = r.s.request_id();
        r.s.deliver(Inbox::Client {
            message: ClientMessage::Request {
                id,
                request: Request::SaveAs {
                    path: path.to_string_lossy().into_owned(),
                },
            },
            reply: tx,
        });
        channels.push(rx);
    }
    release_tx.send(()).unwrap();
    release_tx.send(()).unwrap();
    r.s.settle_docs();
    for mut rx in channels {
        assert!(matches!(
            rx.try_recv().unwrap(),
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        ));
    }
}

#[test]
fn a_failed_save_is_an_io_error_and_the_workspace_stays_dirty() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let good = fs::read_to_string(r.env.show_path()).unwrap();
    rename(&mut r.s, 1, "edited");
    // Save As into a folder that does not exist.
    let bad = r.env.show_dir().join("no such folder").join("x.openlab");
    let replies = request(
        &mut r.s,
        Request::SaveAs {
            path: bad.to_string_lossy().into_owned(),
        },
    );
    assert_eq!(error_code(&replies), ErrorCode::Io);
    assert!(r.s.control().is_unsaved());
    assert_eq!(r.s.control().show_path(), Some(r.env.show_path().as_path()));
    assert_eq!(fs::read_to_string(r.env.show_path()).unwrap(), good);
    // And the workspace still saves where it is.
    ok_result(&request(&mut r.s, Request::Save));
    assert!(!r.s.control().is_unsaved());
}

#[test]
fn saving_keeps_backups_and_leaves_no_temporary_files() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    for n in 0..3 {
        r.advance(1000);
        rename(&mut r.s, 1, &format!("edit {n}"));
        ok_result(&request(&mut r.s, Request::Save));
    }
    assert_eq!(
        names(&r.env.show_dir()),
        vec!["My Show backups".to_owned(), "My Show.openlab".to_owned()]
    );
    let backups = openlab_engine::persist::backups_dir(&r.env.show_path()).unwrap();
    // The clock moves a second between saves: rotation leaves the last of the minute.
    assert_eq!(names(&backups).len(), 1);
}

#[test]
fn the_workspace_backup_settings_are_honoured_by_saves() {
    // (back up before saving, rotate, backups left after four saves a second apart): one backup
    // per minute whether or not rotation is on.
    for (before, rotate, expect) in [(true, false, 1usize), (true, true, 1), (false, true, 0)] {
        let mut ws = memo_ws("one", &[1]);
        ws.settings.backup_before_saving = before;
        ws.settings.rotate_backups = rotate;
        let env = env();
        let clock = ManualClock::new(T0);
        let mut c = config(&ws);
        c.app_dirs = Some(env.dirs.clone());
        c.clock = clock.clock();
        let mut s = show_with(ws, c);
        let path = env.show_path();
        ok_result(&request(
            &mut s,
            Request::SaveAs {
                path: path.to_string_lossy().into_owned(),
            },
        ));
        for n in 0..4 {
            clock.advance(1000);
            rename(&mut s, 1, &format!("edit {n}"));
            ok_result(&request(&mut s, Request::Save));
        }
        let backups = openlab_engine::persist::backups_dir(&path).unwrap();
        assert_eq!(
            names(&backups).len(),
            expect,
            "before {before}, rotate {rotate}"
        );
    }
}

#[test]
fn workspace_settings_travel_with_the_file_and_machine_settings_do_not() {
    let mut ws = memo_ws("one", &[1]);
    ws.settings.min_go_interval = 0.5;
    ws.settings.panic_duration = 3.0;
    ws.settings.osc_port = 54_321;
    ws.settings.osc_access = openlab_core::OscAccess::new_workspace(77);
    ws.settings.output_min_db = -90.0;
    let mut r = rig(ws.clone());
    let path = r.env.show_path();
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    let text = fs::read_to_string(&path).unwrap();
    // The machine maps the patch to the device "Offline"; the file knows only logical outputs.
    assert!(
        !text.contains("Offline"),
        "device names stay on the machine"
    );
    // Closed first: an open show cannot be opened again.
    let first = r.s.control().doc_ids()[0];
    r.s.close_doc(first, false).unwrap();
    let replies = request(&mut r.s, open(&path));
    ok_result(&replies);
    assert_eq!(snapshot(&replies).workspace.settings, ws.settings);
    assert_eq!(snapshot(&replies).workspace.patches, ws.patches);
}

#[test]
fn autosave_fires_on_the_workspace_interval_and_a_save_clears_it() {
    let ws = memo_ws("one", &[1]);
    let mut r = saved_rig(ws);
    let recovery = r.env.dirs.recovery_dir();
    // Clean: nothing, however long.
    r.advance(3_600_000);
    r.s.settle_docs();
    assert!(names(&recovery).is_empty());
    // Dirty at t: nothing at t + 29.999 s, a file at t + 30 s.
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(29_999);
    r.s.settle_docs();
    assert!(names(&recovery).is_empty());
    r.advance(1);
    r.s.settle_docs();
    assert_eq!(names(&recovery).len(), 1);
    // The recovery file holds the edit and the show file does not.
    let recovered = load_show(&fs::read_to_string(recovery.join(&names(&recovery)[0])).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(recovered.find_cue(id(1)).unwrap().name, "edited");
    // No new autosave of the same revision, however long.
    let before = fs::metadata(recovery.join(&names(&recovery)[0]))
        .unwrap()
        .modified()
        .unwrap();
    r.advance(600_000);
    r.s.settle_docs();
    let after = fs::metadata(recovery.join(&names(&recovery)[0]))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(before, after);
    // The autosave is long out of date, so a newer edit is written at the next tick; the one
    // after that waits one interval from it.
    let recovered_name = |r: &Rig| {
        let dir = r.env.dirs.recovery_dir();
        load_show(&fs::read_to_string(dir.join(&names(&dir)[0])).unwrap())
            .unwrap()
            .workspace
            .find_cue(id(1))
            .unwrap()
            .name
            .clone()
    };
    rename(&mut r.s, 1, "edited again");
    r.s.settle_docs();
    assert_eq!(recovered_name(&r), "edited again");
    rename(&mut r.s, 1, "edited a third time");
    r.s.settle_docs();
    r.advance(29_999);
    r.s.settle_docs();
    assert_eq!(
        recovered_name(&r),
        "edited again",
        "not before the interval has passed"
    );
    r.advance(1);
    r.s.settle_docs();
    assert_eq!(recovered_name(&r), "edited a third time");
    // Saving removes it.
    ok_result(&request(&mut r.s, Request::Save));
    assert!(names(&recovery).is_empty());
}

/// The name of cue 1 in the recovery file of `workspace` at `show`.
fn recovered_at(r: &Rig, workspace: openlab_core::WorkspaceId, show: &Path) -> String {
    let file = r.env.dirs.recovery_path(workspace, Some(show));
    load_show(&fs::read_to_string(file).unwrap())
        .unwrap()
        .workspace
        .find_cue(id(1))
        .unwrap()
        .name
        .clone()
}

/// Save As from P1 to P2 with no edit since it began: P1's autosave holds nothing P2 does not,
/// so it goes, and is not offered again beside P2 (#383).
#[test]
fn save_as_removes_the_autosave_left_at_the_old_path() {
    let ws = memo_ws("one", &[1]);
    let mut r = saved_rig(ws);
    let workspace = r.s.control().workspace().id;
    let old = r.env.show_path();
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    assert_eq!(recovered_at(&r, workspace, &old), "edited");
    let new = r.env.show_dir().join("moved.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: new.to_string_lossy().into_owned(),
        },
    ));
    r.s.settle_docs();
    assert!(names(&r.env.dirs.recovery_dir()).is_empty());
    assert!(matches!(
        data(&request(&mut r.s, Request::ScanRecovery)),
        ResultData::RecoveryEntries { entries } if entries.is_empty()
    ));
}

/// Autosaves set aside from P1 were written by an earlier run and may hold the newest work: a
/// Save As to P2 removes only this doc's own autosave at P1, and the recovery scan still offers
/// the set-aside file.
#[test]
fn save_as_keeps_the_autosaves_set_aside_from_the_old_path() {
    let ws = memo_ws("one", &[1]);
    let mut r = saved_rig(ws);
    let workspace = r.s.control().workspace().id;
    let old = r.env.show_path();
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    let own = r.env.dirs.recovery_path(workspace, Some(&old));
    let stem = own.file_stem().unwrap().to_str().unwrap().to_owned();
    let aside = r
        .env
        .dirs
        .recovery_dir()
        .join(format!("{stem}.000000000001000.stale.openlab"));
    fs::copy(&own, &aside).unwrap();
    let new = r.env.show_dir().join("moved.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: new.to_string_lossy().into_owned(),
        },
    ));
    r.s.settle_docs();
    assert!(!own.exists(), "the doc's own autosave is removed");
    assert!(aside.exists(), "the set-aside autosave stays");
    assert!(matches!(
        data(&request(&mut r.s, Request::ScanRecovery)),
        ResultData::RecoveryEntries { entries }
            if entries.len() == 1 && entries[0].stale
    ));
}

/// A plain Save removes this doc's own autosave and keeps the files set aside from the path.
#[test]
fn save_keeps_the_autosaves_set_aside_from_the_path() {
    let ws = memo_ws("one", &[1]);
    let mut r = saved_rig(ws);
    let workspace = r.s.control().workspace().id;
    let old = r.env.show_path();
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    let own = r.env.dirs.recovery_path(workspace, Some(&old));
    let stem = own.file_stem().unwrap().to_str().unwrap().to_owned();
    let aside = r
        .env
        .dirs
        .recovery_dir()
        .join(format!("{stem}.000000000001000.stale.openlab"));
    fs::copy(&own, &aside).unwrap();
    ok_result(&request(&mut r.s, Request::Save));
    r.s.settle_docs();
    assert!(!own.exists(), "the doc's own autosave is removed");
    assert!(aside.exists(), "the set-aside autosave stays");
}

/// An edit made while the Save As to P2 is written is in P1's autosave and not in P2: that
/// autosave stays until an autosave at P2 holds the edit, and while another workspace has P1
/// open it stays, since it may be that one's (#383).
#[test]
fn an_autosave_left_at_the_old_path_stays_while_it_holds_edits_or_another_workspace_has_it() {
    let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release));
    let entered_tx = Mutex::new(entered_tx);
    let held = Arc::clone(&hold);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save && held.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let ws = memo_ws("one", &[1]);
    // The Save As is held past an autosave interval, which is not a stalled write.
    let mut r = rig_tweak(ws, |c| {
        c.save_hook = Some(hook);
        c.doc_timeout = std::time::Duration::from_secs(600);
    });
    let _unblock = Unblock(release_tx.clone());
    let old = r.env.show_path();
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: old.to_string_lossy().into_owned(),
        },
    ));
    let workspace = r.s.control().workspace().id;
    let recovery = r.env.dirs.recovery_dir();
    // Autosaved long ago; the edit made while the save is held is autosaved once the workspace
    // has been quiet for the interval.
    rename(&mut r.s, 1, "before");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    r.advance(60_000);
    r.s.settle_docs();
    assert_eq!(recovered_at(&r, workspace, &old), "before");

    // Save As to P2, held on the writer; an edit meanwhile is autosaved at P1 once it is done.
    hold.store(true, std::sync::atomic::Ordering::SeqCst);
    let new = r.env.show_dir().join("moved.openlab");
    let (tx, mut answer) = reply_channel();
    let request_id = r.s.request_id();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: request_id,
            request: Request::SaveAs {
                path: new.to_string_lossy().into_owned(),
            },
        },
        reply: tx,
    });
    r.s.tick();
    entered.recv().unwrap();
    // Delivered, not sent: sending waits for the writer.
    let (tx, _edited) = reply_channel();
    let edit_id = r.s.request_id();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Command {
            id: edit_id,
            command: Box::new(Command::SetCueProperty {
                id: id(1),
                property: CueProperty::Name {
                    value: "during".into(),
                },
            }),
            coalesce: None,
        },
        reply: tx,
    });
    r.s.tick();
    // Quiet for the autosave interval: it is due while the Save As is still held.
    r.advance(30_000);
    r.s.tick();
    hold.store(false, std::sync::atomic::Ordering::SeqCst);
    release_tx.send(()).unwrap();
    r.s.settle_docs();
    let got = answer.try_recv();
    assert!(
        matches!(
            got,
            Ok(ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            })
        ),
        "{got:?}"
    );
    assert!(!fs::read_to_string(&new).unwrap().contains("during"));
    assert_eq!(
        recovered_at(&r, workspace, &old),
        "during",
        "kept: P2 lacks it"
    );

    // Another workspace opens P1: P1's autosave may be its, so an autosave at P2 leaves it.
    let other =
        r.s.open_doc(openlab_engine::control::DocSource::Open {
            path: old.clone(),
            recovery: Some(RecoveryChoice::Ignore),
            standby: None,
        })
        .unwrap();
    rename(&mut r.s, 1, "after");
    r.s.settle_docs();
    r.advance(30_000);
    r.s.settle_docs();
    assert_eq!(recovered_at(&r, workspace, &new), "after");
    assert_eq!(
        recovered_at(&r, workspace, &old),
        "during",
        "P1 is open elsewhere"
    );

    // Closed again (a copy with a fresh id, so unsaved): the next autosave at P2 removes it.
    r.s.close_doc(other, true).unwrap();
    rename(&mut r.s, 1, "later");
    r.s.settle_docs();
    r.advance(30_000);
    r.s.settle_docs();
    assert_eq!(recovered_at(&r, workspace, &new), "later");
    assert_eq!(
        names(&recovery),
        vec![
            r.env
                .dirs
                .recovery_path(workspace, Some(&new))
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        ]
    );
}

/// A recovery file the operator kept when opening P1 (`ignore`: offered again next time) holds
/// edits that are nowhere else: a Save As to P2 without an edit leaves it alone, since this doc
/// never wrote it (#383).
#[test]
fn a_recovery_file_kept_at_open_survives_a_save_as_elsewhere() {
    let ws = memo_ws("one", &[1]);
    let mut r = saved_rig(ws);
    let workspace = r.s.control().workspace().id;
    let old = r.env.show_path();
    // Unsaved edits autosaved at P1 (as a crashed run leaves them).
    rename(&mut r.s, 1, "crash");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    assert_eq!(recovered_at(&r, workspace, &old), "crash");
    let file = r.env.dirs.recovery_path(workspace, Some(&old));
    let bytes = fs::read(&file).unwrap();
    let doc = r.s.control().doc_ids()[0];
    r.s.close_doc(doc, true).unwrap();
    r.s.settle_docs();
    fs::write(&file, &bytes).unwrap();
    // The operator opens P1 and ignores the offered recovery ("offered again next time").
    r.s.open_doc(openlab_engine::control::DocSource::Open {
        path: old.clone(),
        recovery: Some(RecoveryChoice::Ignore),
        standby: None,
    })
    .unwrap();
    assert_eq!(r.s.control().workspace().id, workspace);
    assert!(file.exists(), "ignored recovery kept after open");
    let new = r.env.show_dir().join("copy.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: new.to_string_lossy().into_owned(),
        },
    ));
    r.s.settle_docs();
    r.s.tick();
    r.s.settle_docs();
    assert!(
        !fs::read_to_string(&new).unwrap().contains("crash"),
        "P2 lacks the crash edits"
    );
    assert!(
        file.exists(),
        "the kept recovery of P1, whose edits are nowhere else, was deleted"
    );
}

#[test]
fn an_untitled_workspace_autosaves_under_its_id_alone() {
    let mut r = rig(memo_ws("one", &[1]));
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    let id = r.s.control().workspace().id;
    assert_eq!(
        names(&r.env.dirs.recovery_dir()),
        vec![format!("{id}.openlab")]
    );
}

/// The app tells another copy's autosave from the open doc's own by the `path_hash` in
/// `workspaces`, so it must be the hash the autosave is named and listed by.
#[test]
fn the_workspace_list_carries_the_hash_its_autosave_is_named_by() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(31_000);
    r.s.settle_docs();
    let entries = match data(&request(&mut r.s, Request::ScanRecovery)) {
        ResultData::RecoveryEntries { entries } => entries,
        other => panic!("{other:?}"),
    };
    assert_eq!(entries.len(), 1);
    let listed = r.s.control().workspace_list();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].path_hash.is_some());
    assert_eq!(listed[0].path_hash, entries[0].path_hash);
    let id = r.s.control().workspace().id;
    assert_eq!(
        names(&r.env.dirs.recovery_dir()),
        vec![format!(
            "{id}-{}.openlab",
            entries[0].path_hash.as_deref().unwrap()
        )]
    );
    // A doc never saved lists no hash, as its autosave is named by its id alone.
    let untitled = rig(memo_ws("two", &[2]));
    assert_eq!(untitled.s.control().workspace_list()[0].path_hash, None);
}

/// Simulates an unclean exit: a show saved at `path`, edited and autosaved, then dropped
/// without a save. Returns the show path and the workspace id.
fn crash_with_autosave(r: Rig) -> (Env, PathBuf, openlab_core::WorkspaceId) {
    let mut r = r;
    let path = r.env.show_path();
    rename(&mut r.s, 1, "unsaved work");
    r.s.tick();
    r.advance(31_000);
    r.s.settle_docs();
    let id = r.s.control().workspace().id;
    let recovery = r.env.dirs.recovery_path(id, Some(&path));
    assert!(recovery.exists());
    // File times, not the (virtual) clock, decide: the autosave is newer than the show.
    set_mtime(&path, 1_000_000);
    set_mtime(&recovery, 2_000_000);
    let Rig { env, .. } = r;
    (env, path, id)
}

fn restart(env: Env, ws: Workspace) -> Rig {
    let clock = ManualClock::new(T0);
    let time = ProbeTime::new();
    let mut c = config(&ws);
    c.app_dirs = Some(env.dirs.clone());
    c.clock = clock.clock();
    c.stall_clock = time.clock();
    c.autosave_clock = time.clock();
    Rig {
        s: show_with(ws, c),
        env,
        clock,
        time,
    }
}

#[test]
fn recovery_is_offered_on_open_after_an_unclean_exit_and_nothing_changes_until_answered() {
    let (env, path, _) = crash_with_autosave(saved_rig(memo_ws("one", &[1])));
    let mut r = restart(env, memo_ws("blank", &[5]));
    let revision = r.s.control().revision();
    let replies = request(&mut r.s, open(&path));
    match data(&replies) {
        ResultData::RecoveryOffer {
            path: offered,
            workspace_name,
            modified_ms,
        } => {
            assert_eq!(
                offered,
                path.to_string_lossy(),
                "the offer names the open it answers"
            );
            assert_eq!(workspace_name, "one");
            assert_eq!(modified_ms, 2_000_000);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        !replies
            .iter()
            .any(|m| matches!(m, ServerMessage::Snapshot { .. }))
    );
    assert_eq!(r.s.control().revision(), revision);
    assert_eq!(r.s.control().workspace().name, "blank");

    // Restore: the autosave opens, bound to the show path, dirty until saved.
    let replies = request(
        &mut r.s,
        Request::Open {
            path: path.to_string_lossy().into_owned(),
            recovery: Some(RecoveryChoice::Restore),
            standby: None,
        },
    );
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.workspace.find_cue(id(1)).unwrap().name, "unsaved work");
    assert!(snap.document.dirty);
    assert_eq!(snap.document.path.as_deref(), Some(path.to_str().unwrap()));
    // Saving makes it the file and removes the autosave.
    ok_result(&request(&mut r.s, Request::Save));
    assert!(!r.s.control().is_unsaved());
    assert!(names(&r.env.dirs.recovery_dir()).is_empty());
    let on_disk = load_show(&fs::read_to_string(&path).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(on_disk.find_cue(id(1)).unwrap().name, "unsaved work");
}

#[test]
fn ignoring_the_recovery_opens_the_saved_file_and_keeps_the_autosave() {
    let (env, path, id) = crash_with_autosave(saved_rig(memo_ws("one", &[1])));
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(
        &mut r.s,
        Request::Open {
            path: path.to_string_lossy().into_owned(),
            recovery: Some(RecoveryChoice::Ignore),
            standby: None,
        },
    );
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.workspace.find_cue(id_of(1)).unwrap().name, "cue 1");
    assert!(!snap.document.dirty);
    assert!(r.env.dirs.recovery_path(id, Some(&path)).exists());
}

/// A show opened with where its lists stood by in an engine that is gone stands there from the start, GO
/// on the same list. What the show no longer has is passed over: a list whose cue is gone stands at its
/// first, the list GO is on stays that list, and a cart, a list that is gone and a cue of another list
/// move nothing. A list named twice stands where it was named last.
#[test]
fn a_show_opens_with_its_lists_where_they_stood_and_passes_over_what_is_gone() {
    let list = |n: u128| openlab_core::CueListId(uuid::Uuid::from_u128(n));
    let mut show = memo_ws("one", &[1, 2]);
    let main = show.cue_lists[0].id;
    for (n, cues) in [(70, [3, 4]), (71, [5, 6]), (72, [7, 8]), (73, [9, 10])] {
        let mut more = show.cue_lists[0].clone();
        more.id = list(n);
        more.cues = cues.map(|c| cue(c, CueKind::Memo)).to_vec();
        show.cue_lists.push(more);
    }
    show.cue_lists[4].cart = Some(openlab_core::CartGrid::default());
    for (n, tile) in show.cue_lists[4].cues.iter_mut().enumerate() {
        tile.cart_position = Some(openlab_core::CartPosition {
            row: 0,
            column: n as u16,
        });
    }
    let head = |list, cue: Option<u128>| StandbyHead {
        list,
        cue: cue.map(id),
    };
    let playheads = vec![
        head(main, None),
        head(list(70), Some(99)),
        head(list(71), None),
        head(list(72), Some(2)),
        head(list(73), Some(10)),
        head(list(99), Some(1)),
        head(main, Some(2)),
    ];
    let stood = [
        head(main, Some(2)),
        head(list(70), Some(3)),
        head(list(71), None),
        head(list(72), Some(7)),
        head(list(73), None),
    ];
    // The active list's cue is gone; then the list itself is, or it is a cart now.
    for (n, (active, then)) in [(70, list(70)), (99, main), (73, main)]
        .into_iter()
        .enumerate()
    {
        let mut r = rig(memo_ws("blank", &[20]));
        let path = r.env.show_dir().join(format!("{n}.openlab"));
        write_show(&path, &show);
        let replies = request(
            &mut r.s,
            Request::Open {
                path: path.to_string_lossy().into_owned(),
                recovery: None,
                standby: Some(Box::new(Standby {
                    playheads: playheads.clone(),
                    active_list: Some(list(active)),
                    last_heard_ms: None,
                })),
            },
        );
        ok_result(&replies);
        let snap = snapshot(&replies);
        let heads = heads_of(snap);
        for at in &stood {
            assert!(heads.contains(at), "{at:?} in {heads:?}");
        }
        assert_eq!(snap.playheads.len(), stood.len());
        assert_eq!(snap.active_list, Some(then));
        assert!(!snap.document.dirty);
    }
}

/// Where the lists of a snapshot stand, without the numbers of the changes that put them there.
fn heads_of(snapshot: &Snapshot) -> Vec<StandbyHead> {
    let heads = snapshot.playheads.iter();
    heads
        .map(|h| StandbyHead {
            list: h.list,
            cue: h.cue,
        })
        .collect()
}

/// The same for an autosave opened from the list of them.
#[test]
fn an_autosave_opens_with_its_lists_where_they_stood() {
    let (env, _, workspace_id) = crash_with_autosave(saved_rig(memo_ws("one", &[1, 2])));
    let mut r = restart(env, memo_ws("blank", &[5]));
    let main = memo_ws("one", &[]).cue_lists[0].id;
    let playheads = vec![StandbyHead {
        list: main,
        cue: Some(id(2)),
    }];
    let replies = request(
        &mut r.s,
        Request::OpenRecovery {
            workspace_id,
            path_hash: None,
            modified_ms: None,
            standby: Some(Box::new(Standby {
                playheads: playheads.clone(),
                active_list: Some(main),
                last_heard_ms: None,
            })),
        },
    );
    ok_result(&replies);
    assert_eq!(heads_of(snapshot(&replies)), playheads);
}

#[test]
fn a_stale_autosave_is_not_offered() {
    let (env, path, id) = crash_with_autosave(saved_rig(memo_ws("one", &[1])));
    // The show file was saved after the autosave (a save elsewhere that left it behind).
    let recovery = env.dirs.recovery_path(id, Some(&path));
    set_mtime(&path, 3_000_000);
    set_mtime(&recovery, 2_000_000);
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, open(&path));
    ok_result(&replies);
    assert!(
        matches!(data(&replies), ResultData::Opened { .. }),
        "opened, no offer"
    );
    assert!(!snapshot(&replies).document.dirty);
    // Moved aside, not deleted.
    assert!(
        names(&r.env.dirs.recovery_dir())
            .iter()
            .any(|n| n.contains(".stale."))
    );
}

#[test]
fn an_unusable_autosave_is_a_warning_not_a_failure() {
    let (env, path, id) = crash_with_autosave(saved_rig(memo_ws("one", &[1])));
    let recovery = env.dirs.recovery_path(id, Some(&path));
    fs::write(&recovery, "garbage").unwrap();
    set_mtime(&recovery, 5_000_000);
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, open(&path));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert!(
        snap.warnings.iter().any(|w| matches!(
            w,
            openlab_core::protocol::WireWarning::Notice { code, .. } if code == "recovery_unusable"
        )),
        "{:?}",
        snap.warnings
    );
}

#[test]
fn a_corrupt_show_offers_the_recovery_scan_and_open_recovery_restores_untitled() {
    let (env, path, id) = crash_with_autosave(saved_rig(memo_ws("one", &[1])));
    fs::write(&path, "{ corrupt").unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    assert_eq!(
        error_code(&request(&mut r.s, open(&path))),
        ErrorCode::BadShowFile
    );
    let entries = match data(&request(&mut r.s, Request::ScanRecovery)) {
        ResultData::RecoveryEntries { entries } => entries,
        other => panic!("{other:?}"),
    };
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.workspace_id, id);
    assert_eq!(entry.show_name.as_deref(), Some("one"));
    assert!(!entry.stale);
    assert!(entry.path_hash.is_some());

    // Nothing changed so far; now open the entry.
    assert_eq!(r.s.control().workspace().name, "blank");
    let replies = request(
        &mut r.s,
        Request::OpenRecovery {
            workspace_id: entry.workspace_id,
            path_hash: entry.path_hash.clone(),
            modified_ms: entry.modified_ms,
            standby: None,
        },
    );
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(
        snap.workspace.find_cue(id_of(1)).unwrap().name,
        "unsaved work"
    );
    assert_eq!(
        snap.document.path, None,
        "untitled: a save has to choose a path"
    );
    assert!(snap.document.dirty);
    assert_eq!(
        error_code(&request(&mut r.s, Request::Save)),
        ErrorCode::NoWorkspace
    );
    let saved = r.env.show_dir().join("recovered.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: saved.to_string_lossy().into_owned(),
        },
    ));
    assert!(!r.s.control().is_unsaved());
    let on_disk = load_show(&fs::read_to_string(&saved).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(on_disk.find_cue(id_of(1)).unwrap().name, "unsaved work");
}

#[test]
fn open_recovery_errors() {
    let mut r = rig(memo_ws("one", &[1]));
    let unknown = openlab_core::WorkspaceId(uuid::Uuid::from_u128(77));
    let replies = request(
        &mut r.s,
        Request::OpenRecovery {
            workspace_id: unknown,
            path_hash: None,
            modified_ms: None,
            standby: None,
        },
    );
    assert_eq!(error_code(&replies), ErrorCode::NotFound);
    // An empty folder scans to an empty list.
    match data(&request(&mut r.s, Request::ScanRecovery)) {
        ResultData::RecoveryEntries { entries } => assert!(entries.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn only_one_document_request_at_a_time() {
    let mut r = rig(memo_ws("one", &[1]));
    let other = r.env.show_dir().join("other.openlab");
    write_show(&other, &memo_ws("other", &[7]));
    let (tx1, mut rx1) = reply_channel();
    let (tx2, mut rx2) = reply_channel();
    for (n, tx) in [(1, tx1), (2, tx2)] {
        r.s.deliver(Inbox::Client {
            message: ClientMessage::Request {
                id: RequestId(n),
                request: open(&other),
            },
            reply: tx,
        });
    }
    r.s.settle_docs();
    let second = rx2.try_recv().unwrap();
    assert!(matches!(
        second,
        ServerMessage::Result {
            outcome: Outcome::Error(ref e),
            ..
        } if e.code == ErrorCode::CommandRefused
    ));
    // The first completed normally: another doc is open beside the first.
    let kinds: Vec<_> = std::iter::from_fn(|| rx1.try_recv().ok()).collect();
    assert!(matches!(
        kinds[..],
        [ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }]
    ));
    let docs = r.s.control().doc_ids();
    assert_eq!(docs.len(), 2);
    assert_eq!(
        r.s.control().doc(docs[1]).unwrap().workspace().name,
        "other"
    );
}

/// The doc open keeps playing and editing while another is read (the file opens beside
/// it; the edit is not thrown away, and the open is not refused for it).
#[test]
fn an_edit_made_while_a_file_is_read_stays_in_its_doc() {
    let mut r = rig(memo_ws("one", &[1]));
    let other = r.env.show_dir().join("other.openlab");
    write_show(&other, &memo_ws("other", &[7]));
    let (tx, mut rx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(1),
            request: open(&other),
        },
        reply: tx,
    });
    // The edit is handled before the worker's answer is.
    let id = r.s.request_id();
    let (etx, _erx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Command {
            id,
            command: Box::new(Command::SetCueProperty {
                id: show::id(1),
                property: CueProperty::Name {
                    value: "edited".into(),
                },
            }),
            coalesce: None,
        },
        reply: etx,
    });
    r.s.settle_docs();
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    ));
    assert_eq!(r.s.control().workspace().name, "one");
    assert_eq!(cue_name(&r.s, 1), "edited");
    assert!(r.s.control().is_unsaved());
    assert_eq!(r.s.control().doc_ids().len(), 2);
}

/// A stage's mask is a media path like a cue's: a Save As elsewhere keeps a relative one naming
/// the same file, and makes an absolute one inside the new folder relative to it.
#[test]
fn save_as_in_another_folder_keeps_stage_masks_pointing_at_the_same_files() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    fs::create_dir_all(a.path().join("masks")).unwrap();
    let oval = a.path().join("masks").join("oval.png");
    fs::write(&oval, b"not read here").unwrap();
    let inside = b.path().join("edge.png");
    fs::write(&inside, b"not read here").unwrap();
    let mut ws = workspace(vec![]);
    let mut one = openlab_core::Stage::new(
        openlab_core::StageId(uuid::Uuid::from_u128(0x5a01)),
        "One",
        1920,
        1080,
    );
    one.mask = Some(MediaRef::new("masks/oval.png"));
    let mut two = openlab_core::Stage::new(
        openlab_core::StageId(uuid::Uuid::from_u128(0x5a02)),
        "Two",
        1920,
        1080,
    );
    two.mask = Some(MediaRef::new(inside.to_string_lossy().replace('\\', "/")));
    ws.stages = vec![one, two];
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    r.s.settle_media();
    let b_show = b.path().join("copy.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: b_show.to_string_lossy().into_owned(),
        },
    ));
    let masks = |ws: &Workspace| -> Vec<String> {
        ws.stages
            .iter()
            .map(|s| {
                s.mask
                    .as_ref()
                    .map(|m| m.as_str().to_owned())
                    .unwrap_or_default()
            })
            .collect()
    };
    let expected = vec![
        oval.to_string_lossy().replace('\\', "/"),
        "edge.png".to_owned(),
    ];
    let saved = load_show(&fs::read_to_string(&b_show).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(masks(&saved), expected, "the saved copy");
    assert_eq!(
        masks(r.s.control().workspace()),
        expected,
        "the live workspace"
    );
}

#[test]
fn save_as_in_another_folder_keeps_relative_media_pointing_at_the_same_files() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    fs::create_dir_all(a.path().join("sfx")).unwrap();
    let sound = a.path().join("sfx").join("hit.wav");
    fs::copy(wav(&dc(800, 0.5)), &sound).unwrap();
    let mut ws = workspace(vec![audio(1, &sound, 0)]);
    if let Some(c) = ws.cue_lists[0].cues.first_mut()
        && let CueKind::Audio { media, .. } = &mut c.kind
    {
        *media = Some(MediaRef::new("sfx/hit.wav"));
    }
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    r.s.settle_media();
    r.s.take_outbound();
    let b_show = b.path().join("copy.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: b_show.to_string_lossy().into_owned(),
        },
    ));
    let expected = {
        let mut p = sound.to_string_lossy().into_owned();
        if cfg!(windows) {
            p = p.replace('\\', "/");
        }
        p
    };
    let media_of = |ws: &Workspace| match &ws.find_cue(id(1)).unwrap().kind {
        CueKind::Audio { media, .. } => media.clone().unwrap().as_str().to_owned(),
        other => panic!("not an audio cue: {other:?}"),
    };
    let saved = load_show(&fs::read_to_string(&b_show).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(media_of(&saved), expected, "the saved copy");
    assert_eq!(
        media_of(r.s.control().workspace()),
        expected,
        "the live workspace"
    );
    assert!(!r.s.control().is_unsaved());
    // Every client is told: the cues changed without an edit of theirs.
    let broadcast = r.s.take_outbound();
    let snap = broadcast
        .iter()
        .find_map(|m| match m {
            ServerMessage::Snapshot { snapshot } => Some(snapshot),
            _ => None,
        })
        .expect("snapshot");
    assert_eq!(media_of(&snap.workspace), expected);
    assert!(!snap.document.can_undo);
    // The file is still found from the new folder, and plays: an empty catalog would show no
    // problem either.
    r.s.settle_media();
    assert!(r.s.control().snapshot().problems.is_empty());
    let from = r.s.audio().len();
    start(&mut r.s, 1);
    r.s.run(BLOCK * 20);
    assert!(
        r.s.audio()[from..].iter().any(|x| *x != 0.0),
        "the cue plays after the folder change"
    );
    // The original file is untouched.
    let original = load_show(&fs::read_to_string(a.path().join("show.openlab")).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(media_of(&original), "sfx/hit.wav");
}

/// Two cues with relative media in folder A, shown as a saved show; Save As into folder B
/// must re-spell both references.
fn two_relative_cues() -> (tempfile::TempDir, tempfile::TempDir, Rig, PathBuf) {
    two_relative_cues_with(None)
}

/// [`two_relative_cues`], with `hook` called on the writer thread before each save.
fn two_relative_cues_with(
    hook: Option<SaveHook>,
) -> (tempfile::TempDir, tempfile::TempDir, Rig, PathBuf) {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    fs::create_dir_all(a.path().join("sfx")).unwrap();
    let sound = a.path().join("sfx").join("hit.wav");
    fs::copy(wav(&dc(800, 0.5)), &sound).unwrap();
    let mut ws = workspace(vec![audio(1, &sound, 0), audio(2, &sound, 0)]);
    for c in &mut ws.cue_lists[0].cues {
        if let CueKind::Audio { media, .. } = &mut c.kind {
            *media = Some(MediaRef::new("sfx/hit.wav"));
        }
    }
    // These tests follow references through a move: a file set on a cue stays where it is
    // (copying into the show folder is tested in `copy_media.rs`).
    ws.settings.copy_media_on_add = false;
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), hook);
    r.s.settle_media();
    r.s.take_outbound();
    let b_show = b.path().join("copy.openlab");
    (a, b, r, b_show)
}

fn media_of(ws: &Workspace, n: u128) -> String {
    match &ws.find_cue(id(n)).unwrap().kind {
        CueKind::Audio { media, .. } => media.clone().unwrap().as_str().to_owned(),
        other => panic!("not an audio cue: {other:?}"),
    }
}

fn error_logs(out: &[ServerMessage]) -> Vec<&str> {
    out.iter()
        .filter_map(|m| match m {
            ServerMessage::Log {
                level: openlab_core::protocol::LogLevel::Error,
                message,
            } => Some(message.as_str()),
            _ => None,
        })
        .collect()
}

/// Sends a Save As of the first doc to `path` without waiting for the writer, so a test can act
/// while it is written; [`OfflineShow::settle_docs`] then answers it on `replies`.
fn start_save_as(s: &mut OfflineShow, path: &Path) -> openlab_engine::control::ReplyRx {
    let (tx, replies) = reply_channel();
    let id = s.request_id();
    s.control_mut().handle(Inbox::Client {
        message: ClientMessage::Request {
            id,
            request: Request::SaveAs {
                path: path.to_string_lossy().into_owned(),
            },
        },
        reply: tx,
    });
    replies
}

/// A Save As into another folder ends the same whether the doc takes up the copy and index the
/// writer thread prepared (nothing changed since the save began) or works the move out again on
/// the control thread (a rename came between): the references name the same file from the new
/// folder, each file is probed once more, there, and no cue has a problem; a cue playing through
/// the Save As plays on to its end.
#[test]
fn a_save_as_taken_up_from_the_writer_ends_as_one_worked_out_on_the_control_thread() {
    let mut ends = Vec::new();
    for rename_between in [false, true] {
        let (a, _b, mut r, b_show) = two_relative_cues();
        let doc = r.s.control().doc_ids()[0];
        let tickets = r.s.control().doc(doc).unwrap().media_tickets();
        start(&mut r.s, 2);
        r.s.run(BLOCK * 2);
        let mut replies = start_save_as(&mut r.s, &b_show);
        if rename_between {
            rename(&mut r.s, 1, "renamed during the save");
        }
        r.s.settle_docs();
        let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
        ok_result(&answers);
        r.s.settle_media();
        let view = r.s.control().doc(doc).unwrap();
        assert_eq!(view.moves_taken_up(), u64::from(!rename_between));
        assert_eq!(view.show_path(), Some(b_show.as_path()));
        let file = a.path().join("sfx").join("hit.wav");
        let ws = view.workspace();
        if rename_between {
            assert_eq!(ws.find_cue(id(1)).unwrap().name, "renamed during the save");
        }
        for n in [1, 2] {
            assert_eq!(Path::new(&media_of(ws, n)), file, "cue {n}");
            assert!(view.engine().problems(id(n)).is_empty(), "cue {n}");
        }
        assert_eq!(
            r.s.control().engine().state(id(2)),
            openlab_core::CueState::Running
        );
        let heard = r.s.audio().len();
        r.s.run(BLOCK * 20);
        assert!(
            r.s.audio()[heard..].iter().any(|x| *x != 0.0),
            "cue 2 plays on"
        );
        let probes = r.s.control().doc(doc).unwrap().media_tickets() - tickets;
        ends.push((probes, ws_without_names(r.s.control().workspace())));
        assert_eq!(r.s.stalls(), 0);
    }
    assert_eq!(
        ends[0].0, 1,
        "the one file, probed again from the new folder"
    );
    assert_eq!(ends[0], ends[1]);
}

/// Adds an Audio cue `n` on `file` at the end of the first doc's list (the engine stores the
/// path relative to the show folder when it lies inside it).
fn add_audio(s: &mut OfflineShow, n: u128, file: &Path) {
    let id_ = s.request_id();
    let list = s.control().workspace().cue_lists[0].id;
    let index = s.control().workspace().cue_lists[0].cues.len();
    ok_result(&s.send(ClientMessage::Command {
        id: id_,
        coalesce: None,
        command: Box::new(Command::AddCue {
            at: openlab_core::Position {
                list,
                parent: None,
                index,
            },
            cue: audio(n, file, 0),
            auto_number: false,
        }),
    }));
}

/// A Save As into the show's parent folder, then one back into the show's own folder asked
/// before the first is answered (that one moves nothing when asked, so nothing is prepared for
/// it): the second answer re-spells the references the first left for the folder the show ends
/// in, so they name the same file there, as the copy on disk does.
#[test]
fn a_save_as_back_into_the_folder_asked_before_a_move_is_answered_respells_the_references() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("A");
    fs::create_dir_all(a.join("sfx")).unwrap();
    let sound = a.join("sfx").join("hit.wav");
    fs::copy(wav(&dc(800, 0.5)), &sound).unwrap();
    let mut ws = workspace(vec![audio(1, &sound, 0)]);
    if let CueKind::Audio { media, .. } = &mut ws.cue_lists[0].cues[0].kind {
        *media = Some(MediaRef::new("sfx/hit.wav"));
    }
    let a_show = a.join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    r.s.settle_media();
    let (one, two) = (root.path().join("one.openlab"), a.join("two.openlab"));
    let mut first = start_save_as(&mut r.s, &one);
    let mut second = start_save_as(&mut r.s, &two);
    r.s.settle_docs();
    for replies in [&mut first, &mut second] {
        let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
        ok_result(&answers);
    }
    r.s.settle_media();
    assert_eq!(r.s.control().show_path(), Some(two.as_path()));
    let live = r.s.control().workspace();
    assert_eq!(media_of(live, 1), "sfx/hit.wav");
    assert!(r.s.control().engine().problems(id(1)).is_empty());
    let saved = load_show(&fs::read_to_string(&two).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(media_of(&saved, 1), "sfx/hit.wav");
}

/// A Save As into another folder whose copy needs no re-spelling (every reference absolute and
/// outside the new folder), with a cue added while it is written on a file in the show's folder
/// (stored relative to it): that cue's reference is re-spelled for the new folder and the cue
/// finds its file.
#[test]
fn a_cue_added_during_a_save_as_that_needed_no_respelling_follows_the_move() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    fs::create_dir_all(a.path().join("sfx")).unwrap();
    let sound = a.path().join("sfx").join("hit.wav");
    fs::copy(wav(&dc(800, 0.5)), &sound).unwrap();
    let elsewhere = wav(&dc(800, 0.5));
    let mut ws = workspace(vec![audio(1, &elsewhere, 0)]);
    // The copy of an added file into the show folder runs on its own thread and would retarget
    // cue 2 to `audio/` when it lands, before or after the move; this test follows the move
    // (copying is tested in `copy_media.rs`).
    ws.settings.copy_media_on_add = false;
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    r.s.settle_media();
    let mut replies = start_save_as(&mut r.s, &b.path().join("copy.openlab"));
    // Handled before the save is answered (`send` waits for the writer only afterwards).
    add_audio(&mut r.s, 2, &sound);
    r.s.settle_docs();
    let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
    ok_result(&answers);
    r.s.settle_media();
    let live = r.s.control().workspace();
    assert_eq!(Path::new(&media_of(live, 2)), sound);
    assert_eq!(Path::new(&media_of(live, 1)), elsewhere);
    for n in [1, 2] {
        assert!(r.s.control().engine().problems(id(n)).is_empty(), "cue {n}");
    }
}

/// A cue added while a Save As into another folder is written is not in the copy the writer
/// thread prepared: the doc does not take that copy up (it would lose the cue) but works the
/// move out again, so the new cue's reference, stored relative to the old folder, is re-spelled
/// with the others to name its file from the new one, and the cue is probed there and plays.
#[test]
fn a_cue_added_during_a_save_as_elsewhere_is_kept_and_follows_the_move() {
    let (a, _b, mut r, b_show) = two_relative_cues();
    let doc = r.s.control().doc_ids()[0];
    let file = a.path().join("sfx").join("hit.wav");
    let mut replies = start_save_as(&mut r.s, &b_show);
    let id_ = r.s.request_id();
    let list = r.s.control().workspace().cue_lists[0].id;
    ok_result(&r.s.send(ClientMessage::Command {
        id: id_,
        coalesce: None,
        command: Box::new(Command::AddCue {
            at: openlab_core::Position {
                list,
                parent: None,
                index: 2,
            },
            cue: audio(3, &file, 0),
            auto_number: false,
        }),
    }));
    r.s.settle_docs();
    let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
    ok_result(&answers);
    r.s.settle_media();
    let view = r.s.control().doc(doc).unwrap();
    assert_eq!(view.moves_taken_up(), 0, "worked out again");
    let ws = view.workspace();
    for n in [1, 2, 3] {
        assert_eq!(Path::new(&media_of(ws, n)), file, "cue {n}");
        assert!(view.engine().problems(id(n)).is_empty(), "cue {n}");
    }
    // Still unsaved: the copy on disk lacks the cue added meanwhile.
    assert!(view.is_unsaved());
    let heard = r.s.audio().len();
    start(&mut r.s, 3);
    r.s.run(BLOCK * 4);
    assert!(
        r.s.audio()[heard..].iter().any(|x| *x != 0.0),
        "cue 3 plays"
    );
    assert_eq!(r.s.stalls(), 0);
}

/// The snapshot every client is sent after a Save As into another folder holds the workspace as
/// the doc has it: the media references re-spelled for the new folder, Show Mode as set, and
/// the edit made while the copy was written when the move was worked out again.
#[test]
fn the_snapshot_after_a_save_as_elsewhere_is_the_docs_workspace() {
    for rename_between in [false, true] {
        let (a, _b, mut r, b_show) = two_relative_cues();
        let doc = r.s.control().doc_ids()[0];
        set_show_mode(&mut r, true);
        r.s.take_outbound();
        let mut replies = start_save_as(&mut r.s, &b_show);
        if rename_between {
            rename(&mut r.s, 1, "renamed during the save");
        }
        r.s.settle_docs();
        let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
        ok_result(&answers);
        r.s.settle_media();
        let sent = r.s.take_outbound();
        let snap = sent
            .iter()
            .rev()
            .find_map(|m| match m {
                ServerMessage::Snapshot { snapshot } => Some(snapshot),
                _ => None,
            })
            .expect("a snapshot after the move");
        let view = r.s.control().doc(doc).unwrap();
        assert_eq!(view.moves_taken_up(), u64::from(!rename_between));
        assert_eq!(snap.workspace, *view.workspace(), "rename {rename_between}");
        assert_eq!(snap.document.path.as_deref(), b_show.to_str());
        assert!(snap.document.show_mode);
        let file = a.path().join("sfx").join("hit.wav");
        assert_eq!(Path::new(&media_of(&snap.workspace, 2)), file);
    }
}

/// The wake that answers a Save As into another folder takes up the copy and the new catalog but
/// leaves handing its new files to the media watch share to the next wake, so the answer's wake
/// stays short; the share has them after that one (the file is watched once). That a file gone
/// in between is still heard is `a_shared_file_gone_before_the_new_keys_of_a_moved_doc_are_handed_over_is_heard_by_both`.
#[test]
fn a_save_as_elsewhere_hands_its_new_files_to_the_watch_the_wake_after_the_answer() {
    let (a, _b, mut r, b_show) = two_relative_cues();
    let doc = r.s.control().doc_ids()[0];
    let mut replies = start_save_as(&mut r.s, &b_show);
    let mut answered = None;
    for n in 0..200 {
        let handed = r.s.control().discards_handed();
        r.s.tick();
        // The replaced workspace, history, catalog and what is left of the index: as one.
        assert!(r.s.control().discards_handed() <= handed + 1);
        if r.s.control().doc(doc).unwrap().moves_taken_up() == 1 {
            answered = Some(n);
            break;
        }
        r.s.wait_step();
    }
    assert!(answered.is_some(), "the save was never taken up");
    let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
    ok_result(&answers);
    assert!(
        r.s.control().doc(doc).unwrap().key_changes_pending() > 0,
        "left for the next wake"
    );
    r.s.tick();
    assert_eq!(r.s.control().doc(doc).unwrap().key_changes_pending(), 0);
    r.s.settle_media();
    let file = a.path().join("sfx").join("hit.wav");
    assert!(file.exists());
    assert_eq!(r.s.control().watched_files(), 1);
}

/// Saves asked again and again while the first is written, with nothing edited since, are that one: one
/// write, and an answer each. One after an edit, or with Show Mode switched, is a write of its own.
#[test]
fn saves_of_what_is_being_written_already_are_that_save() {
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&writes);
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Mutex::new(release);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_with(memo_ws("one", &[1]), None, Some(hook));
    release_tx.send(()).unwrap();
    let path = r.env.show_path();
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    let mut asked = Vec::new();
    let mut ask = |r: &mut Rig, what: Request, times: usize| {
        for _ in 0..times {
            let (to, replies) = reply_channel();
            let id = r.s.request_id();
            r.s.control_mut().handle(Inbox::Client {
                message: ClientMessage::Request {
                    id,
                    request: what.clone(),
                },
                reply: to,
            });
            asked.push(replies);
        }
    };
    rename(&mut r.s, 1, "edited");
    ask(&mut r, Request::Save, 20);
    for _ in 0..40 {
        release_tx.send(()).unwrap();
    }
    r.s.settle_docs();
    let written = || writes.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(written(), 2, "the Save As and one save");
    ask(&mut r, Request::SetShowMode { on: true }, 1);
    ask(&mut r, Request::Save, 1);
    ask(&mut r, Request::SetShowMode { on: false }, 1);
    ask(&mut r, Request::Save, 1);
    r.s.settle_docs();
    for replies in &mut asked {
        let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
        assert_eq!(answers.len(), 1);
        ok_result(&answers);
    }
    let saved = load_show(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(!saved.workspace.show_mode);
    assert_eq!(saved.workspace.find_cue(id(1)).unwrap().name, "edited");

    // One that says the same as the save under way, but with another asked for between them, is its own.
    let mut asked = Vec::new();
    let mut ask = |r: &mut Rig, what: Request| {
        let (to, replies) = reply_channel();
        let (id, request) = (r.s.request_id(), what);
        r.s.control_mut().handle(Inbox::Client {
            message: ClientMessage::Request { id, request },
            reply: to,
        });
        asked.push(replies);
    };
    rename(&mut r.s, 1, "again");
    ask(&mut r, Request::Save);
    ask(&mut r, Request::SetShowMode { on: true });
    ask(&mut r, Request::Save);
    ask(&mut r, Request::SetShowMode { on: false });
    ask(&mut r, Request::Save);
    for _ in 0..3 {
        release_tx.send(()).unwrap();
    }
    r.s.settle_docs();
    for replies in &mut asked {
        let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
        ok_result(&answers);
    }
    let saved = load_show(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        !saved.workspace.show_mode,
        "the last save is what the file holds"
    );
}

/// Two Saves As into two other folders asked one after the other, before either is answered:
/// the first is taken up as the writer thread prepared it; the second was prepared from the doc
/// in its first folder, so it is worked out again from the doc as the first left it. The
/// references end naming the same file from the last folder.
#[test]
fn two_saves_as_elsewhere_in_flight_at_once_end_in_the_last_folder() {
    let (a, b, mut r, _) = two_relative_cues();
    let c = tempfile::tempdir().unwrap();
    let doc = r.s.control().doc_ids()[0];
    let (first, last) = (b.path().join("one.openlab"), c.path().join("two.openlab"));
    let mut one = start_save_as(&mut r.s, &first);
    let mut two = start_save_as(&mut r.s, &last);
    r.s.settle_docs();
    for replies in [&mut one, &mut two] {
        let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
        ok_result(&answers);
    }
    r.s.settle_media();
    let view = r.s.control().doc(doc).unwrap();
    assert_eq!(view.show_path(), Some(last.as_path()));
    assert_eq!(view.moves_taken_up(), 1);
    let file = a.path().join("sfx").join("hit.wav");
    for n in [1, 2] {
        assert_eq!(Path::new(&media_of(view.workspace(), n)), file, "cue {n}");
        assert!(view.engine().problems(id(n)).is_empty(), "cue {n}");
    }
    let saved = load_show(&fs::read_to_string(&last).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(view.workspace(), &saved);
}

/// A Save As into another folder that cannot be written changes nothing in the doc, though the
/// writer thread re-spelled its copy and indexed it for that folder: the references, the show
/// path, the catalog (no file probed again) and the undo history are as they were.
#[test]
fn a_failed_save_as_elsewhere_leaves_the_doc_as_it_was() {
    let (_a, b, mut r, _) = two_relative_cues();
    rename(&mut r.s, 1, "edited");
    let doc = r.s.control().doc_ids()[0];
    let before = r.s.control().workspace().clone();
    let path = r.s.control().show_path().map(Path::to_path_buf);
    let tickets = r.s.control().doc(doc).unwrap().media_tickets();
    let bad = b.path().join("no such folder").join("copy.openlab");
    let replies = request(
        &mut r.s,
        Request::SaveAs {
            path: bad.to_string_lossy().into_owned(),
        },
    );
    assert_eq!(error_code(&replies), ErrorCode::Io);
    r.s.settle_media();
    let view = r.s.control().doc(doc).unwrap();
    assert_eq!(view.workspace(), &before);
    assert_eq!(media_of(view.workspace(), 1), "sfx/hit.wav");
    assert_eq!(view.show_path(), path.as_deref());
    assert_eq!(view.media_tickets(), tickets);
    assert!(view.snapshot().document.can_undo);
    assert!(view.is_unsaved());
    assert!(view.engine().problems(id(1)).is_empty());
    assert_eq!(view.moves_taken_up(), 0);
}

/// `ws` with every cue's name cleared and its media references reduced to their file names, so
/// two workspaces kept in different temp folders compare by what they hold.
fn ws_without_names(ws: &Workspace) -> Workspace {
    let mut ws = ws.clone();
    for (cue, media) in openlab_core::media_of_cues(&ws.clone()) {
        let name = Path::new(media.as_str())
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let c = ws.find_cue_mut(cue).unwrap();
        c.name.clear();
        if let CueKind::Audio { media, .. } = &mut c.kind {
            *media = Some(MediaRef::new(name));
        }
    }
    ws
}

/// A save-as to another folder re-spells relative references in the live workspace: that edit
/// reaches the cue engine with no signal by hand (the workspace's write guard tells it).
#[test]
fn a_save_as_that_respells_references_reaches_the_cue_engine_without_a_signal() {
    let (_a, _b, mut r, b_show) = two_relative_cues();
    assert_engine_follows(&mut r.s, |s| {
        ok_result(&request(
            s,
            Request::SaveAs {
                path: b_show.to_string_lossy().into_owned(),
            },
        ));
    });
    assert_ne!(media_of(r.s.control().workspace(), 1), "sfx/hit.wav");
}

#[test]
fn a_relink_of_the_save_copy_that_cannot_roll_back_saves_the_workspace_as_it_is() {
    // The copy's relink, on the writer thread, fails at its second cue and cannot be undone.
    let hook = SaveHook(Arc::new(|kind: JobKind| {
        if kind == JobKind::Save {
            openlab_core::fault::inject(0, 1, true);
        }
    }));
    let (_a, _b, mut r, b_show) = two_relative_cues_with(Some(hook));
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: b_show.to_string_lossy().into_owned(),
        },
    ));
    let out = r.s.take_outbound();
    assert!(
        error_logs(&out)
            .iter()
            .any(|m| m.contains("partly changed")),
        "{out:?}"
    );
    // The file holds neither half-relinked reference: it is the workspace as it was.
    let saved = load_show(&fs::read_to_string(&b_show).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(media_of(&saved, 1), "sfx/hit.wav");
    assert_eq!(media_of(&saved, 2), "sfx/hit.wav");
    // Not rebased, as for any refused relink: the live workspace matches the file.
    assert_eq!(r.s.control().workspace(), &saved);
}

#[test]
fn a_relink_after_a_folder_change_that_cannot_roll_back_is_an_unundoable_edit() {
    let (_a, _b, mut r, b_show) = two_relative_cues();
    // The save copy's relink, on the writer thread, is fine. A rename before the save is
    // answered makes the live workspace's relink run on the control thread, where it fails at
    // its second cue.
    let (tx, mut replies) = reply_channel();
    let id = r.s.request_id();
    r.s.control_mut().handle(Inbox::Client {
        message: ClientMessage::Request {
            id,
            request: Request::SaveAs {
                path: b_show.to_string_lossy().into_owned(),
            },
        },
        reply: tx,
    });
    openlab_core::fault::inject(0, 1, true);
    rename(&mut r.s, 1, "renamed during the save");
    r.s.settle_docs();
    let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
    ok_result(&answers);
    let out = r.s.take_outbound();
    assert!(
        error_logs(&out)
            .iter()
            .any(|m| m.contains("partly changed")),
        "{out:?}"
    );
    // The saved copy is fully rebased; the live one has only the first cue re-spelled, and
    // every client is sent that whole model.
    let saved = load_show(&fs::read_to_string(&b_show).unwrap())
        .unwrap()
        .workspace;
    assert_ne!(media_of(&saved, 2), "sfx/hit.wav");
    let live = r.s.control().workspace();
    assert_eq!(media_of(live, 1), media_of(&saved, 1));
    assert_eq!(media_of(live, 2), "sfx/hit.wav");
    let snap = out
        .iter()
        .find_map(|m| match m {
            ServerMessage::Snapshot { snapshot } => Some(snapshot),
            _ => None,
        })
        .expect("snapshot");
    assert_eq!(&snap.workspace, live);
    assert!(!snap.document.can_undo);
}

#[test]
fn without_an_application_folder_saving_is_an_io_error_not_a_crash() {
    let ws = memo_ws("one", &[1]);
    let c = config(&ws);
    let mut s = show_with(ws, c);
    let path = fresh_path("openlab");
    assert_eq!(
        error_code(&request(
            &mut s,
            Request::SaveAs {
                path: path.to_string_lossy().into_owned()
            }
        )),
        ErrorCode::Io
    );
    // Open and New still work.
    write_show(&path, &memo_ws("other", &[3]));
    ok_result(&request(&mut s, open(&path)));
    assert_eq!(s.control().workspace().name, "other");
}

#[cfg(unix)]
#[test]
fn opening_a_fifo_is_an_io_error_not_a_hang() {
    let mut r = rig(memo_ws("keep", &[1]));
    let fifo = r.env.show_dir().join("pipe.openlab");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    // Answered at once (`request` fails the test if the worker does not answer in time), and
    // the next request is not refused.
    assert_eq!(error_code(&request(&mut r.s, open(&fifo))), ErrorCode::Io);
    ok_result(&request(&mut r.s, Request::New {}));
}

/// A document hook that blocks its first call until released (a read stuck on a stalled
/// volume); later calls go through.
fn stall_first_read() -> (DocHook, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(entered_tx);
    let release = Mutex::new(release);
    let first = std::sync::atomic::AtomicBool::new(true);
    let hook = DocHook(Arc::new(move || {
        if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    (hook, entered, release_tx)
}

/// A read that stalls times out after the timeout on the monotonic clock: a wall clock
/// stepped forward does not fail it early, and one stepped back does not hold it past it.
#[test]
fn a_stalled_read_times_out_on_time_whatever_the_wall_clock_does() {
    let (hook, entered, release) = stall_first_read();
    let mut r = rig_tweak(memo_ws("one", &[1]), |c| {
        c.doc_hook = Some(hook);
        c.doc_timeout = std::time::Duration::from_secs(20);
    });
    let _unblock = Unblock(release);
    let stuck_show = r.env.show_dir().join("stuck.openlab");
    write_show(&stuck_show, &memo_ws("stuck", &[8]));
    let (tx, mut rx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(1),
            request: open(&stuck_show),
        },
        reply: tx,
    });
    entered.recv().unwrap();
    r.clock.advance(3_600_000);
    r.s.tick();
    assert!(
        rx.try_recv().is_err(),
        "failed by a wall-clock step forward"
    );
    r.clock.advance(-7_200_000);
    r.advance(19_999);
    r.s.tick();
    assert!(rx.try_recv().is_err(), "failed short of the timeout");
    r.advance(1);
    r.s.tick();
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Error(ref e),
            ..
        } if e.code == ErrorCode::Io
    ));
}

#[test]
fn a_stalled_read_times_out_with_io_and_the_next_request_works() {
    let (hook, entered, release) = stall_first_read();
    let mut r = rig_tweak(memo_ws("one", &[1]), |c| {
        c.doc_hook = Some(hook);
        c.doc_timeout = std::time::Duration::from_secs(20);
    });
    let stuck_show = r.env.show_dir().join("stuck.openlab");
    write_show(&stuck_show, &memo_ws("stuck", &[8]));
    let other = r.env.show_dir().join("other.openlab");
    write_show(&other, &memo_ws("other", &[7]));
    let (tx, mut rx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(1),
            request: open(&stuck_show),
        },
        reply: tx,
    });
    entered.recv().unwrap();
    // Still waiting just short of the timeout; a second request is refused meanwhile.
    r.advance(19_999);
    r.s.tick();
    assert!(rx.try_recv().is_err());
    let (rtx, mut rrx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(2),
            request: Request::ScanRecovery,
        },
        reply: rtx,
    });
    assert!(matches!(
        rrx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Error(ref e),
            ..
        } if e.code == ErrorCode::CommandRefused
    ));
    r.advance(1);
    r.s.tick();
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Error(ref e),
            ..
        } if e.code == ErrorCode::Io
    ));
    assert_eq!(r.s.control().stuck_doc_workers(), 1);
    // A fresh worker serves what comes next (the shared queue), over the stuck one.
    ok_result(&request(&mut r.s, Request::New {}));
    let replies = request(&mut r.s, open(&other));
    ok_result(&replies);
    assert_eq!(snapshot(&replies).workspace.name, "other");
    // The stuck read comes back much later: its answer is stale and changes nothing, and the
    // worker leaves.
    release.send(()).unwrap();
    crate::show::spin::spin_until("the stuck worker to leave", || {
        r.s.control().stuck_doc_workers() == 0
    });
    assert_eq!(r.s.control().stuck_doc_workers(), 0);
    r.s.tick();
    assert_eq!(r.s.control().workspace().name, "other");
    assert!(
        rx.try_recv().is_err(),
        "no second answer to the timed-out request"
    );
}

#[test]
fn a_superseded_save_is_answered_with_the_save_that_replaced_it_even_when_the_first_finished() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release));
    let entered_tx = Mutex::new(entered_tx);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_with(memo_ws("one", &[1]), None, Some(hook));
    let _unblock = Unblock(release_tx.clone());
    let path = r.env.show_path();
    let save = |r: &mut Rig| {
        let (tx, rx) = reply_channel();
        let id = r.s.request_id();
        r.s.deliver(Inbox::Client {
            message: ClientMessage::Request {
                id,
                request: Request::SaveAs {
                    path: path.to_string_lossy().into_owned(),
                },
            },
            reply: tx,
        });
        rx
    };
    let mut s1 = save(&mut r);
    entered.recv().unwrap(); // s1 is running
    // Each save holds an edit the previous one lacks, so only a later save may answer for an
    // earlier one.
    let edit = |r: &mut Rig, name: &str| {
        let (tx, _rx) = reply_channel();
        let id = r.s.request_id();
        r.s.deliver(Inbox::Client {
            message: ClientMessage::Command {
                id,
                command: Box::new(Command::SetCueProperty {
                    id: show::id(1),
                    property: CueProperty::Name { value: name.into() },
                }),
                coalesce: None,
            },
            reply: tx,
        });
    };
    edit(&mut r, "two");
    let mut s2 = save(&mut r);
    edit(&mut r, "three");
    let mut s3 = save(&mut r); // replaces s2 in the writer's queue
    release_tx.send(()).unwrap(); // s1 finishes
    entered.recv().unwrap(); // s3 is running
    r.s.tick();
    // s1 is answered; s2 waits for s3 (it is not a failure); s3 is still running.
    assert!(matches!(
        s1.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    ));
    let got = s2.try_recv();
    assert!(
        got.is_err(),
        "s2 waits for the save that replaced it: {got:?}"
    );
    assert!(s3.try_recv().is_err());
    release_tx.send(()).unwrap();
    r.s.settle_docs();
    for rx in [&mut s2, &mut s3] {
        assert!(matches!(
            rx.try_recv().unwrap(),
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        ));
    }
}

/// A show with a missing file on cue 1 and a present one on cue 2.
fn media_ws() -> Workspace {
    let present = wav(&dc(2000, 0.5));
    let missing = fresh_path("wav");
    assert!(!missing.exists());
    workspace(vec![audio(1, &missing, 0), audio(2, &present, 0)])
}

/// The media catalog of the replaced workspace is live: the missing file is a problem of its
/// cue, the present file plays (a catalog that was reset and never refilled has neither).
fn assert_media_is_live(s: &mut OfflineShow, what: &str) {
    s.settle_media();
    let problems = s.control().snapshot().problems;
    assert!(
        problems.iter().any(|p| p.cue == id(1)
            && p.problems
                .iter()
                .any(|x| matches!(x, WireProblem::MediaMissing { .. }))),
        "{what}: no MediaMissing for the missing file: {problems:?}"
    );
    assert!(
        !problems.iter().any(|p| p.cue == id(2)),
        "{what}: {problems:?}"
    );
    let from = s.audio().len();
    start(s, 2);
    s.run(BLOCK * 20);
    assert!(
        s.audio()[from..].iter().any(|x| *x != 0.0),
        "{what}: the present file's cue is silent"
    );
    assert_eq!(s.stalls(), 0);
}

#[test]
fn media_is_probed_again_after_open() {
    let mut r = rig(memo_ws("blank", &[5]));
    let path = r.env.show_dir().join("media.openlab");
    write_show(&path, &media_ws());
    ok_result(&request(&mut r.s, open(&path)));
    assert_media_is_live(&mut r.s, "open");
}

#[test]
fn media_is_probed_again_after_open_recovery() {
    let mut r = rig(media_ws());
    let path = r.env.show_path();
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    let (env, path, id) = crash_with_autosave(r);
    // The show file is damaged: only the autosave is left.
    fs::write(&path, "{ corrupt").unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    ok_result(&request(
        &mut r.s,
        Request::OpenRecovery {
            workspace_id: id,
            path_hash: None,
            modified_ms: None,
            standby: None,
        },
    ));
    assert_media_is_live(&mut r.s, "open_recovery");
}

#[test]
fn an_answer_already_in_the_inbox_when_the_timeout_fires_is_not_reported_as_io() {
    let mut r = rig_tweak(memo_ws("one", &[1]), |c| {
        c.doc_timeout = std::time::Duration::from_secs(20);
    });
    let other = r.env.show_dir().join("other.openlab");
    write_show(&other, &memo_ws("other", &[7]));
    let (tx, mut rx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(1),
            request: open(&other),
        },
        reply: tx,
    });
    // The worker has read the file and posted its answer, which nobody has applied yet.
    crate::show::spin::spin_until("the worker to post its answer", || {
        r.s.control().doc_answers_posted() != 0
    });
    assert_eq!(r.s.control().doc_answers_posted(), 1);
    r.advance(25_000);
    // A tick that does not apply the inbox first: the timeout check runs with the answer unread.
    r.s.control_mut().tick();
    assert!(rx.try_recv().is_err(), "not failed with io");
    assert_eq!(r.s.control().stuck_doc_workers(), 0);
    r.s.tick();
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Ok(OkBody {
                data: Some(ResultData::Opened { .. }),
                ..
            }),
            ..
        }
    ));
    let docs = r.s.control().doc_ids();
    assert_eq!(
        r.s.control().doc(docs[1]).unwrap().workspace().name,
        "other"
    );
}

/// `new` and `open` open another doc beside the one open, which keeps playing; the
/// requester gets `opened { doc }` and no snapshot (a connection bound to the doc gets that),
/// nothing is broadcast as a snapshot, and the app
/// connections get the list with both. Closing the first then stops its cue.
#[test]
fn another_doc_opens_beside_a_playing_one_and_closing_it_stops_its_cues() {
    let path = wav(&dc(16_000, 0.5));
    let mut r = saved_rig(workspace(vec![audio(1, &path, 0), cue(2, CueKind::Memo)]));
    let other = r.env.show_dir().join("other.openlab");
    write_show(&other, &memo_ws("other", &[9]));
    start(&mut r.s, 1);
    r.s.run(BLOCK * 8);
    let first = r.s.control().doc_ids()[0];
    for (n, opened) in [Request::New {}, open(&other)].into_iter().enumerate() {
        r.s.take_outbound();
        let rid = r.s.request_id();
        let replies = r.s.send(ClientMessage::Request {
            id: rid,
            request: opened,
        });
        assert!(
            matches!(
                &replies[..],
                [ServerMessage::Result {
                    outcome: Outcome::Ok(OkBody {
                        data: Some(ResultData::Opened { .. }),
                        ..
                    }),
                    ..
                }]
            ),
            "{replies:?}"
        );
        r.s.run(BLOCK * 4);
        let out = r.s.take_outbound();
        assert!(
            !out.iter()
                .any(|m| matches!(m, ServerMessage::Snapshot { .. })),
            "no snapshot broadcast"
        );
        assert!(out.iter().any(|m| matches!(
            m,
            ServerMessage::Workspaces { workspaces } if workspaces.len() == n + 2
        )));
        assert_eq!(
            r.s.control().engine().state(id(1)),
            openlab_core::CueState::Running,
            "the first doc plays on"
        );
    }
    r.s.close_doc(first, false).unwrap();
    let out = r.s.take_outbound();
    assert!(
        states(&out, id(1))
            .iter()
            .any(|(s, _)| *s == WireCueState::Idle),
        "its clients are told the cue stopped"
    );
    assert!(
        out.iter()
            .any(|m| matches!(m, ServerMessage::Closed { doc } if *doc == first))
    );
    let from = r.s.audio().len() + usize::try_from(BLOCK).unwrap() * 2 * 2;
    r.s.run(BLOCK * 40);
    assert!(r.s.audio()[from..].iter().all(|x| *x == 0.0));
}

/// A show that is open answers `already_open`, also under another spelling of its path.
#[test]
fn opening_an_open_show_again_is_already_open() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    let spelled = format!("{}/./My Show.openlab", r.env.show_dir().display());
    assert_ne!(spelled, path.to_string_lossy());
    for again in [path.to_string_lossy().into_owned(), spelled] {
        let replies = request(
            &mut r.s,
            Request::Open {
                path: again,
                recovery: None,
                standby: None,
            },
        );
        assert_eq!(error_code(&replies), ErrorCode::AlreadyOpen);
    }
    assert_eq!(r.s.control().doc_ids().len(), 1);
}

/// Closing a doc over its unsaved edits removes their autosave even while that autosave is
/// being written: the removal runs after the write, so nothing is left to offer.
#[test]
fn an_autosave_in_flight_cannot_bring_back_edits_the_operator_discarded() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release));
    let entered_tx = Mutex::new(entered_tx);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Autosave {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_with(memo_ws("one", &[1]), None, Some(hook));
    let path = r.env.show_path();
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(31_000);
    r.s.tick();
    entered.recv().unwrap(); // the autosave of the edit is mid-write
    let (tx, mut rx) = reply_channel();
    let id = r.s.request_id();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Close {
            id,
            doc: None,
            discard_changes: true,
        },
        reply: tx,
    });
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    ));
    release_tx.send(()).unwrap();
    r.s.settle_docs();
    assert!(
        names(&r.env.dirs.recovery_dir()).is_empty(),
        "{:?}",
        names(&r.env.dirs.recovery_dir())
    );
    let replies = request(&mut r.s, open(&path));
    assert!(
        matches!(data(&replies), ResultData::Opened { .. }),
        "no offer"
    );
    // The writer has finished everything once it is gone: nothing came back behind the removal.
    let Rig { s, env, .. } = r;
    drop(s);
    assert!(
        names(&env.dirs.recovery_dir()).is_empty(),
        "{:?}",
        names(&env.dirs.recovery_dir())
    );
}

/// Another doc opened beside the first (not closing it, unlike `request`).
fn open_beside(s: &mut OfflineShow, request: Request) -> Vec<ServerMessage> {
    let id = s.request_id();
    s.send(ClientMessage::Request { id, request })
}

fn opened_doc(msgs: &[ServerMessage]) -> openlab_engine::control::DocId {
    match data(msgs) {
        ResultData::Opened { doc } => doc,
        other => panic!("{other:?}"),
    }
}

/// A Save As onto the show file another open doc has is refused with
/// `already_open` and writes nothing, also when the path reaches it through a symlinked folder
/// (the writer compares the files themselves); else the later save of either doc would silently
/// overwrite the other's.
#[test]
fn save_as_onto_another_open_docs_show_is_already_open() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    let before = fs::read_to_string(&path).unwrap();
    let doc = opened_doc(&open_beside(&mut r.s, Request::New {}));
    let save_as = |s: &mut OfflineShow, p: &Path| {
        let id = s.request_id();
        let replies = s.send_doc(
            doc,
            ClientMessage::Request {
                id,
                request: Request::SaveAs {
                    path: p.to_string_lossy().into_owned(),
                },
            },
        );
        assert_eq!(s.stalls(), 0);
        replies
    };
    assert_eq!(
        error_code(&save_as(&mut r.s, &path)),
        ErrorCode::AlreadyOpen
    );
    #[cfg(unix)]
    {
        let link = r.env.show_dir().with_file_name("linked");
        std::os::unix::fs::symlink(r.env.show_dir(), &link).unwrap();
        let via_link = link.join(path.file_name().unwrap());
        assert_eq!(
            error_code(&save_as(&mut r.s, &via_link)),
            ErrorCode::AlreadyOpen
        );
    }
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        before,
        "nothing written"
    );
    let view = r.s.control().doc(doc).unwrap();
    assert_eq!(view.show_path(), None, "the new doc is still untitled");
}

/// An open through a symlinked folder of a show that is open is `already_open`
/// (the document worker compares the files), not a second doc on the same file.
#[cfg(unix)]
#[test]
fn opening_an_open_show_through_a_symlink_is_already_open() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    let link = r.env.show_dir().with_file_name("linked");
    std::os::unix::fs::symlink(r.env.show_dir(), &link).unwrap();
    let replies = open_beside(
        &mut r.s,
        Request::Open {
            path: link
                .join(path.file_name().unwrap())
                .to_string_lossy()
                .into_owned(),
            recovery: None,
            standby: None,
        },
    );
    assert_eq!(error_code(&replies), ErrorCode::AlreadyOpen);
    assert_eq!(r.s.control().doc_ids().len(), 1);
}

/// A show file a Save As is still writing is claimed: opening it meanwhile is
/// `already_open` (its doc only takes the path when the write is done).
#[test]
fn opening_a_show_a_save_as_is_writing_is_already_open() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release));
    let entered_tx = Mutex::new(entered_tx);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_with(memo_ws("one", &[1]), None, Some(hook));
    let _unblock = Unblock(release_tx.clone());
    let path = r.env.show_path();
    // An older file at the path, so `open` would find one.
    write_show(&path, &memo_ws("older", &[2]));
    let (tx, mut rx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(1),
            request: Request::SaveAs {
                path: path.to_string_lossy().into_owned(),
            },
        },
        reply: tx,
    });
    entered.recv().unwrap(); // the save is mid-write
    // Answered at once, on the control thread (the writer is still held).
    let (otx, mut orx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(2),
            request: open(&path),
        },
        reply: otx,
    });
    let replies: Vec<_> = std::iter::from_fn(|| orx.try_recv().ok()).collect();
    assert_eq!(error_code(&replies), ErrorCode::AlreadyOpen);
    release_tx.send(()).unwrap();
    r.s.settle_docs();
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    ));
    assert_eq!(r.s.control().doc_ids().len(), 1);
}

/// A save stuck on a volume that stopped answering is answered `io` after the document
/// timeout, on the engine's clock, instead of leaving the operator (and every later save)
/// waiting.
#[test]
fn a_stalled_save_is_answered_io_after_the_document_timeout() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(entered_tx);
    let release = Mutex::new(release);
    let first = std::sync::atomic::AtomicBool::new(true);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Save && first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_tweak(memo_ws("one", &[1]), |c| {
        c.save_hook = Some(hook);
        c.doc_timeout = std::time::Duration::from_secs(20);
    });
    let _unblock = Unblock(release_tx);
    let (tx, mut rx) = reply_channel();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Request {
            id: RequestId(1),
            request: Request::SaveAs {
                path: r.env.show_path().to_string_lossy().into_owned(),
            },
        },
        reply: tx,
    });
    entered.recv().unwrap();
    r.s.tick();
    // A wall-clock step does not count: only the monotonic stall clock does.
    r.clock.advance(3_600_000);
    r.time.advance(std::time::Duration::from_millis(19_999));
    r.s.tick();
    r.s.tick();
    assert!(rx.try_recv().is_err(), "still waiting short of the timeout");
    r.time.advance(std::time::Duration::from_millis(1));
    r.s.tick();
    r.s.tick();
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Error(ref e),
            ..
        } if e.code == ErrorCode::Io && e.message.contains("did not finish within 20 s")
    ));
}

fn portable(p: &Path) -> String {
    openlab_core::to_portable(p.to_str().unwrap(), openlab_core::PathStyle::host())
}

fn media_cue(n: u128, media: &str) -> openlab_core::Cue {
    let mut c = audio(n, Path::new("x.wav"), 0);
    if let CueKind::Audio { media: m, .. } = &mut c.kind {
        *m = Some(MediaRef::new(media));
    }
    c
}

fn saved_media(path: &Path, n: u128) -> String {
    let saved = load_show(&fs::read_to_string(path).unwrap())
        .unwrap()
        .workspace;
    media_of(&saved, n)
}

fn save_as(s: &mut OfflineShow, path: &Path) {
    ok_result(&request(
        s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
}

#[test]
fn the_first_save_makes_media_inside_the_folder_relative_and_leaves_the_rest_absolute() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let inside = portable(&dir.path().join("media").join("thunder.wav"));
    let outside = portable(&other.path().join("rain.wav"));
    // Not literally inside: `..` and a different case stay as the user gave them.
    let dotted = format!("{}/media/../up.wav", portable(dir.path()));
    let cased = portable(dir.path()).to_uppercase() + "/Cased.wav";
    let ws = workspace(vec![
        media_cue(1, &inside),
        media_cue(2, &outside),
        media_cue(3, &dotted),
        media_cue(4, &cased),
        media_cue(5, "already/relative.wav"),
    ]);
    let mut r = rig(ws);
    rename(&mut r.s, 2, "renamed");
    let show = dir.path().join("first.openlab");
    save_as(&mut r.s, &show);
    let out = r.s.take_outbound();
    let live = r.s.control().workspace().clone();
    assert_eq!(media_of(&live, 1), "media/thunder.wav");
    assert_eq!(media_of(&live, 2), outside);
    assert_eq!(media_of(&live, 3), dotted);
    assert_eq!(media_of(&live, 4), cased);
    assert_eq!(media_of(&live, 5), "already/relative.wav");
    // The file on disk holds the same.
    assert_eq!(saved_media(&show, 1), "media/thunder.wav");
    assert_eq!(saved_media(&show, 2), outside);
    assert_eq!(saved_media(&show, 3), dotted);
    assert!(!r.s.control().is_unsaved());
    // Clients are told, since cues changed without an edit of theirs.
    let snap = out
        .iter()
        .find_map(|m| match m {
            ServerMessage::Snapshot { snapshot } => Some(snapshot),
            _ => None,
        })
        .expect("snapshot");
    assert_eq!(media_of(&snap.workspace, 1), "media/thunder.wav");

    // Undo after the save still works: the earlier edit goes and the paths stay as saved.
    let undo_id = r.s.request_id();
    ok_result(&r.s.send(ClientMessage::Undo { id: undo_id }));
    assert_ne!(cue_name(&r.s, 2), "renamed");
    assert_eq!(media_of(r.s.control().workspace(), 1), "media/thunder.wav");
    assert_eq!(media_of(r.s.control().workspace(), 2), outside);
    assert!(r.s.control().is_unsaved(), "the undo is an edit");
}

#[test]
fn undo_and_redo_of_a_media_edit_after_the_first_save_name_the_same_files() {
    let dir = tempfile::tempdir().unwrap();
    let inside = portable(&dir.path().join("a.wav"));
    let mut r = rig(workspace(vec![media_cue(1, "/Old/old.wav")]));
    set_media(&mut r.s, 1, &inside);
    save_as(&mut r.s, &dir.path().join("s.openlab"));
    assert_eq!(media_of(r.s.control().workspace(), 1), "a.wav");
    let undo_id = r.s.request_id();
    ok_result(&r.s.send(ClientMessage::Undo { id: undo_id }));
    assert_eq!(media_of(r.s.control().workspace(), 1), "/Old/old.wav");
    let redo_id = r.s.request_id();
    ok_result(&r.s.send(ClientMessage::Redo { id: redo_id }));
    // Redo re-applies the value the undo replaced, which was the relative spelling by then.
    assert_eq!(media_of(r.s.control().workspace(), 1), "a.wav");
}

#[test]
fn save_as_to_another_folder_relativizes_only_what_lies_inside_the_new_one() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let in_b = portable(&b.path().join("sfx").join("b.wav"));
    let in_a = portable(&a.path().join("a.wav"));
    let ws = workspace(vec![
        media_cue(1, &in_b),
        media_cue(2, &in_a),
        media_cue(3, "rel/c.wav"),
    ]);
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    let b_show = b.path().join("copy.openlab");
    save_as(&mut r.s, &b_show);
    for ws in [
        r.s.control().workspace().clone(),
        load_show(&fs::read_to_string(&b_show).unwrap())
            .unwrap()
            .workspace,
    ] {
        assert_eq!(media_of(&ws, 1), "sfx/b.wav");
        assert_eq!(media_of(&ws, 2), in_a, "outside the new folder: untouched");
        assert_eq!(
            media_of(&ws, 3),
            portable(&a.path().join("rel").join("c.wav")),
            "a relative path is re-spelled to the same file"
        );
    }
    assert!(!r.s.control().is_unsaved());
}

#[test]
fn an_odd_file_name_is_made_relative_composed_and_a_backslash_is_a_name_on_posix() {
    let dir = tempfile::tempdir().unwrap();
    let base = portable(dir.path());
    // NFD "e" + acute in a sub-folder; a backslash in a name only where it is one.
    let nfd = format!("{base}/Cafe\u{301}/a b.wav");
    let mut cues = vec![media_cue(1, &nfd)];
    if cfg!(unix) {
        cues.push(media_cue(2, &format!("{base}/Door\\Slam.wav")));
    }
    let mut r = rig(workspace(cues));
    save_as(&mut r.s, &dir.path().join("odd.openlab"));
    assert_eq!(media_of(r.s.control().workspace(), 1), "Caf\u{e9}/a b.wav");
    if cfg!(unix) {
        assert_eq!(media_of(r.s.control().workspace(), 2), "Door\\Slam.wav");
    }
}

#[test]
fn save_as_from_one_folder_to_another_drops_history_that_names_relative_paths_of_the_old_one() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let in_b = portable(&b.path().join("b.wav"));
    // Saved in A with a relative file; the edit replaces it with a file that lies inside B, so
    // the Save As to B only turns an absolute path relative, yet the undo step holds "old.wav".
    let ws = workspace(vec![media_cue(1, "old.wav")]);
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    set_media(&mut r.s, 1, &in_b);
    save_as(&mut r.s, &b.path().join("copy.openlab"));
    assert_eq!(media_of(r.s.control().workspace(), 1), "b.wav");
    let snap =
        r.s.take_outbound()
            .into_iter()
            .find_map(|m| match m {
                ServerMessage::Snapshot { snapshot } => Some(snapshot),
                _ => None,
            })
            .expect("snapshot");
    assert!(!snap.document.can_undo, "no step may bring back old.wav");
    let undo_id = r.s.request_id();
    let _ = r.s.send(ClientMessage::Undo { id: undo_id });
    assert_eq!(media_of(r.s.control().workspace(), 1), "b.wav");
}

fn set_show_mode(r: &mut Rig, on: bool) {
    ok_result(&request(&mut r.s, Request::SetShowMode { on }));
}

/// Opens `path` and says whether the workspace came up in Show Mode, as the app sees it.
fn opens_in_show_mode(r: &mut Rig, path: &Path) -> bool {
    let replies = request(&mut r.s, open(path));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert!(
        !snap.workspace.show_mode,
        "the wire workspace never carries the mode: `document` does"
    );
    snap.document.show_mode
}

fn saved_show_mode(path: &Path) -> bool {
    load_show(&fs::read_to_string(path).unwrap())
        .unwrap()
        .workspace
        .show_mode
}

/// SM-01: a workspace saved in Show Mode reopens in Show Mode, one saved in Edit Mode reopens in
/// Edit Mode, a new workspace starts in Edit Mode. Changing the mode does not mark it unsaved.
#[test]
fn show_mode_is_saved_with_the_workspace_and_restored_on_open() {
    let mut r = rig(memo_ws("one", &[1]));
    let (a, b) = (
        r.env.show_dir().join("a.openlab"),
        r.env.show_dir().join("b.openlab"),
    );
    set_show_mode(&mut r, true);
    assert!(!r.s.control().is_unsaved(), "a mode change is not an edit");
    save_as(&mut r.s, &a);
    assert!(saved_show_mode(&a));

    // A new workspace is in Edit Mode, whatever the one before was in.
    let replies = request(&mut r.s, Request::New {});
    assert!(!snapshot(&replies).document.show_mode);
    save_as(&mut r.s, &b);
    assert!(opens_in_show_mode(&mut r, &a), "saved in Show Mode");
    assert!(!r.s.control().is_unsaved(), "opening is not an edit");

    // Back to Edit Mode and a Save: the file says Edit Mode.
    // A plain Save of a clean workspace writes the new mode: no edit is needed.
    set_show_mode(&mut r, false);
    assert!(!r.s.control().is_unsaved());
    ok_result(&request(&mut r.s, Request::Save));
    assert!(!saved_show_mode(&a));
    set_show_mode(&mut r, true);
    ok_result(&request(&mut r.s, Request::Save));
    assert!(saved_show_mode(&a));
    set_show_mode(&mut r, false);
    rename(&mut r.s, 1, "edited");
    ok_result(&request(&mut r.s, Request::Save));
    assert!(!fs::read_to_string(&a).unwrap().contains("show_mode"));
    assert!(!opens_in_show_mode(&mut r, &b));
    assert!(!opens_in_show_mode(&mut r, &a), "saved in Edit Mode");
}

/// Always audition is kept for every client to see (PB-09): in `document`, in a snapshot, and as a
/// warning the pre-show check counts, in Show Mode too. It is no edit and never written to the
/// file; a panic leaves it on, and a workspace opened, this one again too, starts with it off.
#[test]
fn always_audition_is_seen_by_all_unsaved_and_off_at_open() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    let warned = |s: &mut OfflineShow| {
        let done = request(s, Request::PreshowCheck {});
        let report = (done.iter()).find_map(|m| match m {
            ServerMessage::Result {
                outcome:
                    Outcome::Ok(OkBody {
                        data: Some(ResultData::PreshowCheck(report)),
                        ..
                    }),
                ..
            } => Some(report.clone()),
            _ => None,
        });
        let is = |w: &WireWarning| matches!(w, WireWarning::Notice { code, .. } if code == "always_audition");
        report.expect("no report").system.iter().any(is)
    };
    let says = |msgs: &[ServerMessage]| -> Vec<bool> {
        (msgs.iter())
            .filter_map(|m| match m {
                ServerMessage::Document { document } => Some(document.always_audition),
                _ => None,
            })
            .collect()
    };
    assert!(!warned(&mut r.s));
    ok_result(&request(&mut r.s, Request::SetShowMode { on: true }));
    r.s.take_outbound();
    ok_result(&request(&mut r.s, Request::SetAlwaysAudition { on: true }));
    // What it says is true of the outputs chosen: a new show's sound goes out in the show.
    let told = |s: &OfflineShow| {
        let said = |w: &WireWarning| match w {
            WireWarning::Notice { code, message, .. } if code == "always_audition" => {
                Some(message.clone())
            }
            _ => None,
        };
        s.control().snapshot().warnings.iter().find_map(said)
    };
    r.s.run(100);
    let audio = "still going out in the show: audio";
    assert_eq!(told(&r.s).as_deref(), Some(audio));
    ok_result(&request(&mut r.s, Request::SetAlwaysAudition { on: true }));
    r.s.run(100);
    assert_eq!(says(&r.s.take_outbound()), vec![true]);
    assert!(r.s.control().snapshot().document.always_audition);
    assert!(warned(&mut r.s));
    assert!(!r.s.control().is_unsaved(), "a switch is not an edit");
    r.s.transport(TransportAction::PANIC);
    r.s.run(100);
    assert!(r.s.control().snapshot().document.always_audition);
    save_as(&mut r.s, &path);
    let saved = fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("always_audition"));
    for source in [Request::New {}, open(&path)] {
        let replies = request(&mut r.s, source);
        assert!(!snapshot(&replies).document.always_audition);
    }
    assert!(!warned(&mut r.s));
    ok_result(&request(&mut r.s, Request::SetAlwaysAudition { on: true }));
    ok_result(&request(&mut r.s, Request::SetAlwaysAudition { on: false }));
    assert!(!warned(&mut r.s));
}

/// The live fade preview belongs to one workspace: it is reported in `document`, is no edit,
/// is never written to the file, and a workspace opened or created next starts with it off.
#[test]
fn live_fade_preview_is_per_workspace_unsaved_and_off_at_open() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    let replies = request(&mut r.s, Request::SetLiveFadePreview { on: true });
    ok_result(&replies);
    let mut seen = replies;
    r.s.run(100);
    seen.extend(r.s.take_outbound());
    let reported = seen
        .iter()
        .any(|m| matches!(m, ServerMessage::Document { document } if document.live_fade_preview));
    assert!(reported, "{seen:?}");
    assert!(!r.s.control().is_unsaved(), "a toggle is not an edit");
    assert!(r.s.control().engine().live_fade_preview());
    save_as(&mut r.s, &path);
    assert!(
        !fs::read_to_string(&path)
            .unwrap()
            .contains("live_fade_preview")
    );
    // Another workspace starts with it off; so does this one reopened.
    let replies = request(&mut r.s, Request::New {});
    assert!(!snapshot(&replies).document.live_fade_preview);
    assert!(!r.s.control().engine().live_fade_preview());
    let replies = request(&mut r.s, open(&path));
    assert!(!snapshot(&replies).document.live_fade_preview);
}

/// Flow "Capture: the field fills with /btn/7, Capture ticks itself off, and a second message
/// does not change the field" (the engine's part): a capture wait is reported in `document`; the
/// OSC task's message for it ends it, `document` first, then `osc_captured` with the address; a
/// message for an ended or replaced wait changes nothing; a wait ended by the app is gone too.
/// None of it is an edit or saved.
#[test]
fn an_osc_capture_wait_ends_with_its_message_and_ignores_any_other() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let doc = r.s.control().doc_ids()[0];
    let wait = |r: &mut Rig| {
        ok_result(&request(&mut r.s, Request::SetOscCapture { on: true }));
        let documents: Vec<Option<u64>> = (r.s.take_outbound().into_iter())
            .filter_map(|m| match m {
                ServerMessage::Document { document } => Some(document.osc_capture),
                _ => None,
            })
            .collect();
        documents.last().copied().flatten().unwrap()
    };
    let captured = |r: &mut Rig, capture, address: &str| {
        r.s.deliver(Inbox::OscCaptured {
            doc,
            capture,
            address: address.into(),
        });
        r.s.take_outbound()
    };
    let first = wait(&mut r);
    // A second wait replaces the first: the message the first one took is not used.
    let second = wait(&mut r);
    assert_ne!(first, second);
    assert!(captured(&mut r, first, "/old").is_empty());
    let out = captured(&mut r, second, "/btn/7");
    assert!(
        matches!(
            out.as_slice(),
            [
                ServerMessage::Document { document },
                ServerMessage::OscCaptured { address },
            ] if document.osc_capture.is_none() && address == "/btn/7"
        ),
        "{out:?}"
    );
    assert!(
        captured(&mut r, second, "/btn/8").is_empty(),
        "one message per wait"
    );
    // Ended by the app (Esc, the page closed): a late message is dropped.
    let third = wait(&mut r);
    ok_result(&request(&mut r.s, Request::SetOscCapture { on: false }));
    assert!(
        captured(&mut r, third, "/btn/9")
            .into_iter()
            .all(|m| !matches!(m, ServerMessage::OscCaptured { .. }))
    );
    assert!(!r.s.control().is_unsaved(), "a capture is not an edit");
}

/// A wait for an OSC message must not swallow a console's GO during a show: entering Show Mode
/// ends one, and none starts in it (refused, the wait stays off); back in Edit Mode it starts.
#[test]
fn show_mode_ends_an_osc_capture_wait_and_none_starts_in_it() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    // The wait as the last `document` broadcast says.
    let mut last = None;
    let mut waiting = |r: &mut Rig| {
        for m in r.s.take_outbound() {
            if let ServerMessage::Document { document } = m {
                last = document.osc_capture;
            }
        }
        last
    };
    ok_result(&request(&mut r.s, Request::SetOscCapture { on: true }));
    assert!(waiting(&mut r).is_some());
    set_show_mode(&mut r, true);
    assert_eq!(waiting(&mut r), None, "Show Mode ended the wait");
    let replies = request(&mut r.s, Request::SetOscCapture { on: true });
    assert_eq!(error_code(&replies), ErrorCode::CommandRefused);
    assert_eq!(waiting(&mut r), None);
    // Ending a wait is always allowed.
    ok_result(&request(&mut r.s, Request::SetOscCapture { on: false }));
    set_show_mode(&mut r, false);
    ok_result(&request(&mut r.s, Request::SetOscCapture { on: true }));
    assert!(waiting(&mut r).is_some());
}

/// A Save As copy takes the mode the workspace is in at that moment; the file it was opened from
/// is not touched by a mode change.
#[test]
fn save_as_writes_the_current_show_mode() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let copy = r.env.show_dir().join("copy.openlab");
    set_show_mode(&mut r, true);
    save_as(&mut r.s, &copy);
    assert!(saved_show_mode(&copy));
    assert!(!saved_show_mode(&r.env.show_path()));
}

/// Files without a mode (every v7 file) and files with a damaged one open in Edit Mode; the
/// damaged one says so in the open's warnings. Neither is refused.
#[test]
fn old_and_damaged_files_open_in_edit_mode() {
    let mut r = rig(memo_ws("one", &[1]));
    let dir = r.env.show_dir();
    let mut doc: serde_json::Value =
        serde_json::from_str(&save_show(&memo_ws("two", &[1])).unwrap()).unwrap();
    doc["format_version"] = 7.into();
    let old = dir.join("old.openlab");
    fs::write(&old, doc.to_string()).unwrap();
    assert!(!opens_in_show_mode(&mut r, &old));

    doc["format_version"] = openlab_core::FORMAT_VERSION.into();
    doc["workspace"]["id"] = "00000000-0000-4000-8000-0000000000aa".into();
    doc["workspace"]["show_mode"] = "yes".into();
    let damaged = dir.join("damaged.openlab");
    fs::write(&damaged, doc.to_string()).unwrap();
    let replies = request(&mut r.s, open(&damaged));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert!(!snap.document.show_mode);
    assert!(
        snap.warnings.iter().any(|w| matches!(
            w,
            openlab_core::protocol::WireWarning::Notice { code, message, .. }
                if code == "load_repair" && message.contains("Show Mode")
        )),
        "{:?}",
        snap.warnings
    );
}

/// The autosave carries the mode, and both ways of restoring one (the offer on open, and the
/// recovery scan after a corrupt show) bring the workspace back in the mode it was autosaved in:
/// a crash in the middle of a show must not drop the operator out of Show Mode.
#[test]
fn a_recovered_workspace_opens_in_the_mode_it_was_autosaved_in() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    set_show_mode(&mut r, true);
    let (env, path, id) = crash_with_autosave(r);
    assert!(saved_show_mode(&env.dirs.recovery_path(id, Some(&path))));

    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(
        &mut r.s,
        Request::Open {
            path: path.to_string_lossy().into_owned(),
            recovery: Some(RecoveryChoice::Restore),
            standby: None,
        },
    );
    ok_result(&replies);
    assert!(snapshot(&replies).document.show_mode, "restore on open");

    let replies = request(
        &mut r.s,
        Request::OpenRecovery {
            workspace_id: id,
            path_hash: None,
            modified_ms: None,
            standby: None,
        },
    );
    ok_result(&replies);
    assert!(snapshot(&replies).document.show_mode, "open_recovery");
}

/// The recovery file written at shutdown carries the mode too (the engine is stopped in the
/// middle of a show, in Show Mode, with unsaved edits).
#[test]
fn the_shutdown_recovery_write_carries_the_show_mode() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    rename(&mut r.s, 1, "unsaved work");
    set_show_mode(&mut r, true);
    let id = r.s.control().workspace().id;
    r.s.shutdown();
    assert!(saved_show_mode(&r.env.dirs.recovery_path(id, Some(&path))));
}

// ---- Recovering an autosave whose show has media relative to its folder (#565) --------------

/// A show with one Audio cue whose file lies beside it, edited and autosaved, then a crash.
fn crash_with_relative_media() -> (Env, PathBuf, openlab_core::WorkspaceId) {
    let mut r = rig(memo_ws("blank", &[5]));
    fs::copy(wav(&dc(2000, 0.5)), r.env.show_dir().join("rel.wav")).unwrap();
    let path = r.env.show_path();
    write_show(&path, &relative_show());
    ok_result(&request(&mut r.s, open(&path)));
    crash_with_autosave(r)
}

fn relative_show() -> Workspace {
    workspace(vec![audio(1, Path::new("rel.wav"), 0)])
}

fn newest_autosave(workspace_id: openlab_core::WorkspaceId) -> Request {
    Request::OpenRecovery {
        workspace_id,
        path_hash: None,
        modified_ms: None,
        standby: None,
    }
}

fn recovery_source(workspace_id: openlab_core::WorkspaceId) -> DocSource {
    DocSource::Recovery {
        workspace_id,
        path_hash: None,
        modified_ms: None,
        standby: None,
    }
}

fn assert_plays_on_go(s: &mut OfflineShow) {
    s.settle_media();
    assert!(s.control().snapshot().problems.is_empty());
    let from = s.audio().len();
    start(s, 1);
    s.run(BLOCK * 20);
    assert!(s.audio()[from..].iter().any(|x| *x != 0.0), "silent on GO");
}

fn has_media_missing(snap: &Snapshot) -> bool {
    snap.problems.iter().any(|p| {
        p.cue == id(1)
            && p.problems
                .iter()
                .any(|x| matches!(x, WireProblem::MediaMissing { .. }))
    })
}

fn has_untitled_notice(snap: &Snapshot) -> bool {
    snap.warnings.iter().any(|w| {
        matches!(
            w,
            openlab_core::protocol::WireWarning::Notice { code, .. } if code == "recovery_untitled"
        )
    })
}

#[test]
fn a_recovered_autosave_binds_to_its_show_file_and_its_relative_media_plays_on_go() {
    let (env, path, wid) = crash_with_relative_media();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, newest_autosave(wid));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(
        snap.document.path.as_deref(),
        Some(path.to_string_lossy().as_ref())
    );
    assert!(snap.document.dirty);
    assert!(!has_untitled_notice(snap));
    assert_eq!(
        snap.workspace.find_cue(id(1)).unwrap().name,
        "unsaved work",
        "the autosave, not the file"
    );
    assert_plays_on_go(&mut r.s);

    // Its identity is the autosave it came from: the next one replaces it, and a plain Save
    // goes to the show file and clears it.
    let autosave = r.env.dirs.recovery_path(wid, Some(&path));
    rename(&mut r.s, 1, "edited again");
    r.s.tick();
    r.advance(31_000);
    r.s.settle_docs();
    assert_eq!(recovered_at(&r, wid, &path), "edited again");
    match data(&request(&mut r.s, Request::ScanRecovery)) {
        ResultData::RecoveryEntries { entries } => assert_eq!(entries.len(), 1, "{entries:?}"),
        other => panic!("{other:?}"),
    }
    ok_result(&request(&mut r.s, Request::Save));
    r.s.settle_docs();
    assert!(!r.s.control().is_unsaved());
    assert!(!autosave.exists());
    let on_disk = load_show(&fs::read_to_string(&path).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(on_disk.find_cue(id(1)).unwrap().name, "edited again");
}

/// With no file to bind to, the restored workspace is untitled, and says so before a GO: its
/// cue is broken, not silent when it runs.
#[test]
fn an_autosave_whose_show_file_is_gone_damaged_or_replaced_stays_untitled_and_its_cue_reports_it() {
    type Spoil = fn(&Path);
    let ways: [(&str, Spoil); 3] = [
        ("gone", |p| fs::remove_file(p).unwrap()),
        ("damaged", |p| fs::write(p, "{ corrupt").unwrap()),
        ("replaced", |p| {
            write_show(p, &memo_ws("another show", &[9]))
        }),
    ];
    for (what, spoil) in ways {
        let (env, path, wid) = crash_with_relative_media();
        spoil(&path);
        let before = fs::read(&path).ok();
        let mut r = restart(env, memo_ws("blank", &[5]));
        let replies = request(&mut r.s, newest_autosave(wid));
        ok_result(&replies);
        let snap = snapshot(&replies);
        assert_eq!(snap.document.path, None, "{what}");
        assert!(snap.document.dirty, "{what}");
        assert!(has_untitled_notice(snap), "{what}: {:?}", snap.warnings);
        assert!(has_media_missing(snap), "{what}: {:?}", snap.problems);
        assert_eq!(
            error_code(&request(&mut r.s, Request::Save)),
            ErrorCode::NoWorkspace,
            "{what}: a plain Save has no path"
        );
        assert_eq!(
            fs::read(&path).ok(),
            before,
            "{what}: the file is untouched"
        );
    }
}

/// The name of an autosave is what ties it to a path: one that names no path, or another path
/// than its name's hash, or a relative one, binds to nothing, and nothing warns of a file it
/// never knew.
#[test]
fn an_autosave_that_does_not_name_its_file_stays_untitled() {
    let (env, path, wid) = crash_with_relative_media();
    let autosave = env.dirs.recovery_path(wid, Some(&path));
    let stem = autosave.file_stem().unwrap().to_str().unwrap().to_owned();
    let hash = stem.rsplit('-').next().unwrap().to_owned();
    let elsewhere = env.show_dir().join("Elsewhere.openlab");
    let edited = load_show(&fs::read_to_string(&autosave).unwrap())
        .unwrap()
        .workspace;
    let names_nothing = save_show(&edited).unwrap();
    let names_elsewhere = openlab_core::save_recovery(&edited, elsewhere.to_str()).unwrap();
    fs::copy(&path, &elsewhere).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    for (what, text) in [
        ("no path", names_nothing),
        ("another file's path", names_elsewhere),
    ] {
        fs::write(&autosave, text).unwrap();
        let replies = request(
            &mut r.s,
            Request::OpenRecovery {
                workspace_id: wid,
                path_hash: Some(hash.clone()),
                modified_ms: None,
                standby: None,
            },
        );
        ok_result(&replies);
        let snap = snapshot(&replies);
        assert_eq!(snap.document.path, None, "{what}");
        assert!(!has_untitled_notice(snap), "{what}");
        assert!(has_media_missing(snap), "{what}");
    }
}

/// A hostile file can match its own name's hash: a path no file system holds binds to nothing,
/// and is not repeated in a notice.
#[test]
fn an_autosave_naming_a_path_far_too_long_stays_untitled_without_a_notice() {
    let (env, path, wid) = crash_with_relative_media();
    let edited = load_show(&fs::read_to_string(env.dirs.recovery_path(wid, Some(&path))).unwrap())
        .unwrap()
        .workspace;
    fs::remove_file(env.dirs.recovery_path(wid, Some(&path))).unwrap();
    let long = env.show_dir().join("x".repeat(70_000));
    write_recovery(&env.dirs, &edited, Some(&long)).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, newest_autosave(wid));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.document.path, None);
    assert!(!has_untitled_notice(snap), "{:?}", snap.warnings);
}

/// A Finder copy has the workspace id of its original, and its own autosave. Recovering that
/// autosave beside the open original binds it to the copy (with a fresh id, as opening the copy
/// does), and leaves the original alone.
#[test]
fn a_copys_autosave_binds_to_the_copy_beside_the_open_original() {
    let (env, original, wid) = crash_with_relative_media();
    let copies = env.show_dir().join("copies");
    fs::create_dir(&copies).unwrap();
    fs::copy(env.show_dir().join("rel.wav"), copies.join("rel.wav")).unwrap();
    let copy = copies.join("Copy.openlab");
    fs::copy(&original, &copy).unwrap();
    // File times decide, and `fs::copy` keeps the source's time on macOS but not on Linux.
    set_mtime(&copy, 1_000_000);
    let edited =
        load_show(&fs::read_to_string(env.dirs.recovery_path(wid, Some(&original))).unwrap())
            .unwrap()
            .workspace;
    write_recovery(&env.dirs, &edited, Some(&copy)).unwrap();
    let copy_autosave = env.dirs.recovery_path(wid, Some(&copy));
    set_mtime(&copy_autosave, 3_000_000);
    let mut r = restart(env, memo_ws("blank", &[5]));
    let held =
        r.s.open_doc(DocSource::Open {
            path: original.clone(),
            recovery: Some(RecoveryChoice::Ignore),
            standby: None,
        })
        .unwrap();
    let doc = r.s.open_doc(recovery_source(wid)).unwrap();
    r.s.settle_media();
    let snap = r.s.control().doc(doc).unwrap().snapshot();
    assert_eq!(
        snap.document.path.as_deref(),
        Some(copy.to_string_lossy().as_ref())
    );
    assert!(!has_media_missing(&snap), "{:?}", snap.problems);
    assert_ne!(snap.workspace.id, wid, "ids stay unique among open docs");
    let original_snap = r.s.control().doc(held).unwrap().snapshot();
    assert_eq!(
        original_snap.document.path.as_deref(),
        Some(original.to_string_lossy().as_ref())
    );
    assert_eq!(original_snap.workspace.id, wid);
}

/// Two docs never own one file: an autosave of a show open in another workspace is restored
/// beside it, untitled, rather than refused.
#[test]
fn an_autosave_of_a_file_open_in_another_workspace_opens_untitled_beside_it() {
    let (env, path, wid) = crash_with_relative_media();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let held =
        r.s.open_doc(DocSource::Open {
            path: path.clone(),
            recovery: Some(RecoveryChoice::Ignore),
            standby: None,
        })
        .unwrap();
    let doc = r.s.open_doc(recovery_source(wid)).unwrap();
    r.s.settle_docs();
    let snap = r.s.control().doc(doc).unwrap().snapshot();
    assert_eq!(snap.document.path, None);
    assert!(has_untitled_notice(&snap), "{:?}", snap.warnings);
    assert!(has_media_missing(&snap), "{:?}", snap.problems);
    assert_eq!(
        r.s.control()
            .doc(held)
            .unwrap()
            .snapshot()
            .document
            .path
            .as_deref(),
        Some(path.to_string_lossy().as_ref())
    );
}

/// A set-aside autosave is not restored by `open` either: it opens separately, whatever the file
/// times say, so its edits never replace the current autosave or a newer file.
#[test]
fn a_set_aside_autosave_stays_untitled_and_the_current_autosave_is_kept() {
    let (env, path, wid) = crash_with_relative_media();
    let autosave = env.dirs.recovery_path(wid, Some(&path));
    let stem = autosave.file_stem().unwrap().to_str().unwrap().to_owned();
    // Named newer than the show file: only that it was set aside keeps it from binding.
    let stale = env
        .dirs
        .recovery_dir()
        .join(format!("{stem}.000000099999999.stale.openlab"));
    let text = fs::read(&autosave).unwrap();
    fs::copy(&autosave, &stale).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(
        &mut r.s,
        Request::OpenRecovery {
            workspace_id: wid,
            path_hash: Some(stem.rsplit('-').next().unwrap().to_owned()),
            modified_ms: Some(99_999_999),
            standby: None,
        },
    );
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.document.path, None);
    assert!(has_untitled_notice(snap), "{:?}", snap.warnings);
    rename(&mut r.s, 1, "edits to the set-aside work");
    r.s.tick();
    r.advance(31_000);
    r.s.settle_docs();
    assert_eq!(
        fs::read(&autosave).unwrap(),
        text,
        "the current autosave is kept"
    );
}

/// Don't Save on a restored doc drops that doc's edits. The autosave it came from, and any other
/// set aside from that file, may be the only copy of newer work: they stay.
#[test]
fn dont_save_on_a_recovered_workspace_keeps_the_autosaves_it_did_not_write() {
    let (env, path, wid) = crash_with_relative_media();
    let autosave = env.dirs.recovery_path(wid, Some(&path));
    let stem = autosave.file_stem().unwrap().to_str().unwrap().to_owned();
    let dir = env.dirs.recovery_dir();
    let chosen = dir.join(format!("{stem}.000000000001000.stale.openlab"));
    let sibling = dir.join(format!("{stem}.000000000002000.stale.openlab"));
    fs::copy(&autosave, &chosen).unwrap();
    fs::copy(&autosave, &sibling).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));

    // Bound to the file, restored from the current autosave.
    let doc = r.s.open_doc(recovery_source(wid)).unwrap();
    r.s.settle_docs();
    let snap = r.s.control().doc(doc).unwrap().snapshot();
    assert_eq!(
        snap.document.path.as_deref(),
        Some(path.to_string_lossy().as_ref())
    );
    r.s.close_doc(doc, true).unwrap();
    r.s.settle_docs();
    assert!(autosave.exists(), "the autosave it came from");
    assert!(chosen.exists() && sibling.exists(), "the set-aside ones");

    // Untitled, restored from a set-aside one.
    let doc =
        r.s.open_doc(DocSource::Recovery {
            workspace_id: wid,
            path_hash: Some(stem.rsplit('-').next().unwrap().to_owned()),
            modified_ms: Some(1000),
            standby: None,
        })
        .unwrap();
    r.s.settle_docs();
    r.s.close_doc(doc, true).unwrap();
    r.s.settle_docs();
    assert!(autosave.exists() && chosen.exists() && sibling.exists());

    // Bound again, this time autosaved by the doc: the file it wrote goes, the set-aside stay.
    let doc = r.s.open_doc(recovery_source(wid)).unwrap();
    r.s.settle_docs();
    let id = r.s.request_id();
    ok_result(&r.s.send_doc(
        doc,
        ClientMessage::Command {
            id,
            command: Box::new(Command::SetCueProperty {
                id: show::id(1),
                property: CueProperty::Name {
                    value: "more edits".into(),
                },
            }),
            coalesce: None,
        },
    ));
    r.s.tick();
    r.advance(31_000);
    r.s.settle_docs();
    assert!(
        fs::read_to_string(&autosave)
            .unwrap()
            .contains("more edits")
    );
    r.s.close_doc(doc, true).unwrap();
    r.s.settle_docs();
    crate::show::spin::spin_until("the doc's own autosave to be removed", || {
        !autosave.exists()
    });
    assert!(chosen.exists() && sibling.exists(), "the set-aside ones");
}

fn discard_request(
    workspace_id: openlab_core::WorkspaceId,
    path_hash: &str,
    modified_ms: Option<i64>,
) -> Request {
    Request::DiscardRecovery {
        workspace_id,
        path_hash: Some(path_hash.to_owned()),
        modified_ms,
    }
}

/// `discard_recovery` deletes exactly the file it names: a sibling set aside stays, the scan no
/// longer lists it, an unknown selector is `not_found`, and the current autosave of an open
/// workspace is refused.
#[test]
fn discard_recovery_removes_only_the_file_it_names() {
    let (env, path, wid) = crash_with_relative_media();
    let autosave = env.dirs.recovery_path(wid, Some(&path));
    let stem = autosave.file_stem().unwrap().to_str().unwrap().to_owned();
    let hash = stem.rsplit('-').next().unwrap().to_owned();
    let dir = env.dirs.recovery_dir();
    let chosen = dir.join(format!("{stem}.000000000001000.stale.openlab"));
    let sibling = dir.join(format!("{stem}.000000000002000.stale.openlab"));
    fs::copy(&autosave, &chosen).unwrap();
    fs::copy(&autosave, &sibling).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));

    ok_result(&request(&mut r.s, discard_request(wid, &hash, Some(1000))));
    assert!(!chosen.exists());
    assert!(sibling.exists() && autosave.exists());
    assert!(matches!(
        data(&request(&mut r.s, Request::ScanRecovery)),
        ResultData::RecoveryEntries { entries }
            if entries.len() == 2 && entries.iter().all(|e| e.modified_ms != Some(1000))
    ));
    // Gone already, and a hash nothing has: not found, nothing else touched.
    for (hash, ms) in [(hash.as_str(), Some(1000)), ("0000000000000000", None)] {
        assert_eq!(
            error_code(&request(&mut r.s, discard_request(wid, hash, ms))),
            ErrorCode::NotFound
        );
    }
    assert!(sibling.exists() && autosave.exists());

    // The current autosave of a workspace that is open is that workspace's own.
    ok_result(&request(
        &mut r.s,
        Request::Open {
            path: path.to_string_lossy().into_owned(),
            recovery: Some(RecoveryChoice::Ignore),
            standby: None,
        },
    ));
    r.s.settle_docs();
    assert_eq!(
        error_code(&request(&mut r.s, discard_request(wid, &hash, None))),
        ErrorCode::CommandRefused
    );
    assert!(autosave.exists());
}

/// A doc restored from a file set aside takes its contents: its first save removes that file and
/// no other; a restore that is not saved leaves it.
#[test]
fn saving_a_workspace_restored_from_a_set_aside_autosave_removes_that_file() {
    let (env, path, wid) = crash_with_relative_media();
    let autosave = env.dirs.recovery_path(wid, Some(&path));
    let stem = autosave.file_stem().unwrap().to_str().unwrap().to_owned();
    let hash = stem.rsplit('-').next().unwrap().to_owned();
    let dir = env.dirs.recovery_dir();
    let chosen = dir.join(format!("{stem}.000000000001000.stale.openlab"));
    let sibling = dir.join(format!("{stem}.000000000002000.stale.openlab"));
    fs::copy(&autosave, &chosen).unwrap();
    fs::copy(&autosave, &sibling).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let restore = |hash: &str| DocSource::Recovery {
        workspace_id: wid,
        path_hash: Some(hash.to_owned()),
        modified_ms: Some(1000),
        standby: None,
    };

    // Closed without saving: it stays.
    let doc = r.s.open_doc(restore(&hash)).unwrap();
    r.s.settle_docs();
    r.s.close_doc(doc, true).unwrap();
    r.s.settle_docs();
    assert!(chosen.exists());

    // Restored again and saved as a new file: the one restored from goes.
    let doc = r.s.open_doc(restore(&hash)).unwrap();
    r.s.settle_docs();
    let new = r.env.show_dir().join("taken.openlab");
    let id = r.s.request_id();
    ok_result(&r.s.send_doc(
        doc,
        ClientMessage::Request {
            id,
            request: Request::SaveAs {
                path: new.to_string_lossy().into_owned(),
            },
        },
    ));
    r.s.settle_docs();
    crate::show::spin::spin_until("the restored set-aside file to be removed", || {
        !chosen.exists()
    });
    assert!(sibling.exists() && autosave.exists(), "no other file goes");
}

#[test]
fn dont_save_on_an_untitled_workspace_removes_the_autosave_it_wrote() {
    let mut r = rig(memo_ws("one", &[1]));
    let id = r.s.control().workspace().id;
    rename(&mut r.s, 1, "edited");
    r.s.tick();
    r.advance(31_000);
    r.s.settle_docs();
    let autosave = r.env.dirs.recovery_path(id, None);
    assert!(autosave.exists());
    let doc = r.s.control().doc_ids()[0];
    r.s.close_doc(doc, true).unwrap();
    r.s.settle_docs();
    crate::show::spin::spin_until("the autosave to be removed", || !autosave.exists());
}

/// A doc's first autosave stalls and is given up on, and the operator then drops the edits. The
/// write lands late: the removal queued behind it, so the edits are not offered later.
#[test]
fn a_first_autosave_that_stalls_cannot_bring_back_discarded_edits() {
    let (entered_tx, entered) = mpsc::channel::<()>();
    let (release_tx, release) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(entered_tx);
    let release = Mutex::new(release);
    let hook = SaveHook(Arc::new(move |kind: JobKind| {
        if kind == JobKind::Autosave {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release.lock().unwrap().recv();
        }
    }));
    let mut r = rig_tweak(memo_ws("one", &[1]), |c| {
        c.save_hook = Some(hook);
        c.doc_timeout = std::time::Duration::from_secs(20);
    });
    let path = r.env.show_path();
    save_as(&mut r.s, &path);
    r.s.settle_docs();
    let wid = r.s.control().workspace().id;
    rename(&mut r.s, 1, "edits to drop");
    r.s.tick();
    r.advance(31_000);
    r.s.tick();
    entered.recv().unwrap(); // mid-write
    r.s.tick();
    r.time.advance(std::time::Duration::from_secs(21));
    for _ in 0..3 {
        r.s.tick(); // answered Stalled, and the answer collected
    }
    let (tx, mut rx) = reply_channel();
    let id = r.s.request_id();
    r.s.deliver(Inbox::Client {
        message: ClientMessage::Close {
            id,
            doc: None,
            discard_changes: true,
        },
        reply: tx,
    });
    assert!(matches!(
        rx.try_recv().unwrap(),
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    ));
    release_tx.send(()).unwrap();
    let Rig { s, env, .. } = r;
    drop(s);
    crate::show::spin::spin_until("the write that landed late to be removed", || {
        !env.dirs.recovery_path(wid, Some(&path)).exists()
    });
}

/// `open` with `restore` only restores an autosave newer than the file. One the file has
/// overtaken must not bind: a plain Save would roll the newer file back.
#[test]
fn an_autosave_older_than_its_show_file_stays_untitled_and_a_save_cannot_roll_the_file_back() {
    let (env, path, wid) = crash_with_relative_media();
    let mut newer = relative_show();
    newer.id = wid;
    newer.cue_lists[0].cues[0].name = "saved later".into();
    write_show(&path, &newer);
    set_mtime(&path, 3_000_000);
    let before = fs::read(&path).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, newest_autosave(wid));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.document.path, None);
    assert!(has_untitled_notice(snap), "{:?}", snap.warnings);
    assert_eq!(
        error_code(&request(&mut r.s, Request::Save)),
        ErrorCode::NoWorkspace
    );
    assert_eq!(fs::read(&path).unwrap(), before);
}

/// The notice says the workspace has no file: once it has one, it is healthy.
#[test]
fn save_as_clears_the_notice_that_the_recovery_stayed_untitled() {
    let (env, path, wid) = crash_with_relative_media();
    fs::remove_file(&path).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, newest_autosave(wid));
    ok_result(&replies);
    assert!(has_untitled_notice(snapshot(&replies)));
    save_as(&mut r.s, &path);
    r.s.settle_docs();
    r.s.tick();
    let snap = r.s.control().snapshot();
    assert!(!has_untitled_notice(&snap), "{:?}", snap.warnings);
}

/// An autosave whose name matches the path it holds, and that path is one no bound doc can have:
/// relative (it would resolve against the engine's working folder).
#[test]
fn an_autosave_naming_a_relative_path_stays_untitled_without_a_notice() {
    let (env, path, wid) = crash_with_relative_media();
    let edited = load_show(&fs::read_to_string(env.dirs.recovery_path(wid, Some(&path))).unwrap())
        .unwrap()
        .workspace;
    fs::remove_file(env.dirs.recovery_path(wid, Some(&path))).unwrap();
    write_recovery(&env.dirs, &edited, Some(Path::new("relative/show.openlab"))).unwrap();
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, newest_autosave(wid));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.document.path, None);
    assert!(!has_untitled_notice(snap), "{:?}", snap.warnings);
}

/// A show path that is not UTF-8 is not written in the autosave (it can be restored, untitled).
#[cfg(unix)]
#[test]
fn the_autosave_of_a_show_whose_path_is_not_utf8_restores_untitled() {
    use std::os::unix::ffi::OsStrExt;
    let (env, path, wid) = crash_with_relative_media();
    let edited = load_show(&fs::read_to_string(env.dirs.recovery_path(wid, Some(&path))).unwrap())
        .unwrap()
        .workspace;
    fs::remove_file(env.dirs.recovery_path(wid, Some(&path))).unwrap();
    let odd = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/bad\xff.openlab"));
    let file = write_recovery(&env.dirs, &edited, Some(odd)).unwrap();
    assert_eq!(
        openlab_core::recovery_show_path(&fs::read_to_string(file).unwrap()),
        None
    );
    let mut r = restart(env, memo_ws("blank", &[5]));
    let replies = request(&mut r.s, newest_autosave(wid));
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.document.path, None);
    assert!(!has_untitled_notice(snap), "{:?}", snap.warnings);
}

/// Save As from a bound recovery moves the show folder as any Save As does: the relative
/// reference is re-spelled to the same file. The autosave it came from stays (as one restored
/// with `open`), since this doc did not write it.
#[test]
fn save_as_after_a_recovery_keeps_its_relative_media_playing() {
    let (env, path, wid) = crash_with_relative_media();
    let autosave = env.dirs.recovery_path(wid, Some(&path));
    let mut r = restart(env, memo_ws("blank", &[5]));
    ok_result(&request(&mut r.s, newest_autosave(wid)));
    let other = tempfile::tempdir().unwrap();
    let new = other.path().join("Moved.openlab");
    save_as(&mut r.s, &new);
    r.s.settle_docs();
    let snap = r.s.control().snapshot();
    assert_eq!(
        snap.document.path.as_deref(),
        Some(new.to_string_lossy().as_ref())
    );
    assert_ne!(
        saved_media(&new, 1),
        "rel.wav",
        "re-spelled to the same file"
    );
    assert_plays_on_go(&mut r.s);
    assert!(autosave.exists());
}

/// A relative reference with no show folder is a problem on the cue on every path that makes
/// one: a doc installed with it, the first doc of a run, and an edit. Saving beside the file
/// clears it.
#[test]
fn a_relative_reference_with_no_show_folder_is_a_problem_before_go_until_the_first_save() {
    let mut r = rig(relative_show());
    r.s.tick();
    assert!(
        has_media_missing(&r.s.control().snapshot()),
        "the first doc of a run"
    );

    let doc =
        r.s.open_doc(DocSource::Workspace(Box::new(relative_show_with_id())))
            .unwrap();
    assert!(
        has_media_missing(&r.s.control().doc(doc).unwrap().snapshot()),
        "a new doc"
    );

    let mut r2 = rig(workspace(vec![audio(1, &wav(&dc(2000, 0.5)), 0)]));
    r2.s.settle_media();
    assert!(!has_media_missing(&r2.s.control().snapshot()));
    set_media(&mut r2.s, 1, "rel.wav");
    r2.s.tick();
    assert!(
        has_media_missing(&r2.s.control().snapshot()),
        "an edit that makes one"
    );

    fs::copy(wav(&dc(2000, 0.5)), r2.env.show_dir().join("rel.wav")).unwrap();
    let show = r2.env.show_path();
    save_as(&mut r2.s, &show);
    r2.s.settle_docs();
    assert_plays_on_go(&mut r2.s);
}

fn relative_show_with_id() -> Workspace {
    let mut ws = relative_show();
    ws.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(565));
    ws
}

fn inspect_qlab(path: &Path) -> Request {
    Request::InspectQlab {
        path: path.to_string_lossy().into_owned(),
    }
}

#[test]
fn a_file_that_is_not_a_qlab_workspace_is_refused_and_nothing_opens() {
    let mut r = rig(memo_ws("keep", &[1]));
    let path = r.env.show_dir().join("Not QLab.qlab5");
    fs::write(&path, b"just some text").unwrap();
    assert_eq!(
        error_code(&request(&mut r.s, inspect_qlab(&path))),
        ErrorCode::NotQlabWorkspace
    );
    let import = Request::ImportQlab {
        path: path.to_string_lossy().into_owned(),
        cues: vec![],
        other_cues: openlab_core::QlabCueAction::Placeholder,
        audio_patches: vec![],
        video_outputs: vec![],
    };
    assert_eq!(
        error_code(&request(&mut r.s, import)),
        ErrorCode::NotQlabWorkspace
    );
    let missing = r.env.show_dir().join("Gone.qlab5");
    assert_eq!(
        error_code(&request(&mut r.s, inspect_qlab(&missing))),
        ErrorCode::NotFound
    );
    assert_eq!(r.s.control().doc_ids().len(), 1);
    assert_eq!(fs::read(&path).unwrap(), b"just some text");
}

#[test]
fn importing_a_qlab_workspace_finds_media_at_its_last_known_path_and_keeps_device_choices() {
    use crate::qlab_archive::{Archive, V, cue, qlab_file};
    let mut r = rig(memo_ws("keep", &[1]));
    let folder = r.env.show_dir().join("From QLab");
    fs::create_dir_all(&folder).unwrap();
    // The file is not next to the QLab workspace (as QLab saved it), but where it last was.
    let elsewhere = r.env.show_dir().join("Elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let moved = elsewhere.join("tone.wav");
    fs::copy(wav(&dc(2000, 0.5)), &moved).unwrap();

    let mut top = Archive::new();
    let device = {
        let (name, uid) = (top.string("Gone Device"), top.string("gone-uid"));
        top.dict_str(&[
            ("name", name),
            ("deviceUID", uid),
            ("outputChannels", V::Int(2)),
        ])
    };
    let (patch_id, patch_name) = (top.string("P1"), top.string("Main"));
    let patch = top.object(
        "AudioOutputPatch",
        &[
            ("uniqueID", patch_id),
            ("name", patch_name),
            ("cueOutputChannels", V::Int(2)),
            ("deviceDescription", device),
        ],
    );
    let patches = top.array(&[patch]);
    let audio = top.dict_str(&[("audioOutputPatches", patches)]);
    let (route_id, route_name, size) = (
        top.string("R1"),
        top.string("Projector"),
        top.string("{1280, 720}"),
    );
    let route = top.object(
        "VideoOutputRoute",
        &[
            ("uniqueID", route_id),
            ("name", route_name),
            ("naturalSize", size),
        ],
    );
    let routes = top.array(&[route]);
    let video = top.dict_str(&[("routes", routes)]);
    let settings = top.dict_str(&[("Audio", audio), ("Video", video)]);
    let mut cues = Archive::new();
    let alias = {
        let relative = cues.string("audio/tone.wav");
        let last = cues.string(moved.to_str().unwrap());
        cues.object(
            "F53Alias",
            &[("relativePath", relative), ("lastKnownPath", last)],
        )
    };
    let (number, patch) = (cues.string("1"), cues.string("P1"));
    let tone = cue(
        &mut cues,
        "AudioCue",
        "A1",
        &[
            ("number", number),
            ("fileTarget", alias),
            ("audioOutputPatchID", patch),
        ],
    );
    let path = folder.join("Built.qlab5");
    fs::write(
        &path,
        qlab_file(
            "Built",
            top,
            Some(settings),
            cues,
            vec![("Main", vec![tone])],
        ),
    )
    .unwrap();

    let replies = request(
        &mut r.s,
        Request::ImportQlab {
            path: path.to_string_lossy().into_owned(),
            cues: vec![],
            other_cues: openlab_core::QlabCueAction::Placeholder,
            audio_patches: vec![openlab_core::QlabPatchChoice {
                qlab_id: "P1".into(),
                mapping: Some(openlab_core::PatchMapping {
                    device: "Gone Device".into(),
                    channels: vec![0, 1],
                    system: false,
                }),
            }],
            video_outputs: vec![openlab_core::QlabOutputChoice {
                qlab_id: "R1".into(),
                display: Some("no-such-display".into()),
            }],
        },
    );
    ok_result(&replies);
    let snap = snapshot(&replies);
    assert_eq!(snap.document.path, None);
    assert!(snap.document.dirty);
    let ws = &snap.workspace;
    assert_eq!(ws.name, "Built");
    let tone = ws
        .cues()
        .find(|c| c.number.as_deref() == Some("1"))
        .unwrap();
    // Stored in the portable form (forward slashes on Windows too).
    assert_eq!(
        tone.kind.media().unwrap().as_str(),
        MediaRef::new(moved.to_str().unwrap()).as_str()
    );
    assert_eq!(ws.routes.len(), 1);
    assert_eq!(ws.routes[0].name, "Projector");
    assert_eq!((ws.routes[0].width, ws.routes[0].height), (1280, 720));
    // The device this machine lacks is left unmapped (an entry, so the default mapping leaves
    // it too), the display it lacks none; both are logged.
    let machine = r.s.control().machine();
    assert_eq!(machine.patch_mapping(ws.id, ws.patches[0].id), None);
    assert!(machine.patch_entry(ws.id, ws.patches[0].id).is_some());
    assert_eq!(machine.route_display(ws.id, ws.routes[0].id), None);
    let logged = r.s.take_outbound();
    let warned = |what: &str| {
        logged.iter().any(|m| {
            matches!(m, ServerMessage::Log { message, .. }
                if message.contains("device choice was not kept") && message.contains(what))
        })
    };
    assert!(warned("Gone Device"));
    assert!(warned("no-such-display"));
}

/// Copies a QLab-saved fixture (kept on this machine only, never committed) into `dir`.
fn copy_qlab_fixture(name: &str, dir: &Path) -> PathBuf {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qlab")
        .join(name);
    assert!(
        from.is_dir(),
        "needs the local QLab-saved fixtures in engine/fixtures/qlab: {} is missing",
        from.display()
    );
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        fs::create_dir_all(dir.join(&rel)).unwrap();
        for entry in fs::read_dir(from.join(&rel)).unwrap() {
            let entry = entry.unwrap();
            let sub = rel.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                stack.push(sub);
            } else {
                fs::copy(entry.path(), dir.join(&sub)).unwrap();
            }
        }
    }
    dir.join(format!("{name}.qlab5"))
}

#[test]
#[ignore = "needs the local QLab-saved fixtures in engine/fixtures/qlab"]
fn importing_a_qlab_workspace_opens_it_unsaved_with_its_media_and_device_choices() {
    let mut r = rig(memo_ws("keep", &[1]));
    let folder = r.env.show_dir().join("From QLab");
    let path = copy_qlab_fixture("cue-types", &folder);
    let before = fs::read(&path).unwrap();
    let ResultData::QlabReport(report) = data(&request(&mut r.s, inspect_qlab(&path))) else {
        panic!("no report")
    };
    assert_eq!(report.workspace_name, "cue-types");
    let light = report
        .unsupported
        .iter()
        .find(|u| u.qlab_type == "Light")
        .unwrap();
    let (first, second) = (&report.audio_patches[0], &report.audio_patches[1]);
    let replies = request(
        &mut r.s,
        Request::ImportQlab {
            path: path.to_string_lossy().into_owned(),
            cues: vec![openlab_core::QlabCueChoice {
                qlab_id: light.qlab_id.clone(),
                action: openlab_core::QlabCueAction::Delete,
            }],
            other_cues: openlab_core::QlabCueAction::Placeholder,
            audio_patches: vec![
                openlab_core::QlabPatchChoice {
                    qlab_id: first.qlab_id.clone(),
                    mapping: Some(openlab_core::PatchMapping {
                        device: "Offline".into(),
                        channels: vec![0, 1],
                        system: false,
                    }),
                },
                openlab_core::QlabPatchChoice {
                    qlab_id: second.qlab_id.clone(),
                    mapping: None,
                },
            ],
            video_outputs: vec![],
        },
    );
    ok_result(&replies);
    let snap = snapshot(&replies);
    // New, untitled and unsaved; the QLab file untouched.
    assert_eq!(snap.document.path, None);
    assert!(snap.document.dirty);
    assert_eq!(snap.workspace.name, "cue-types");
    assert_eq!(fs::read(&path).unwrap(), before);
    let cues: Vec<_> = snap.workspace.cues().collect();
    assert!(cues.iter().all(|c| c.number.as_deref() != Some("20")));
    assert!(cues.iter().any(|c| c.number.as_deref() == Some("21")));
    // The media found next to the QLab file, as an absolute path.
    let tone = cues
        .iter()
        .find(|c| c.number.as_deref() == Some("1"))
        .unwrap();
    let want = folder.join("audio/tone-mono.wav");
    assert_eq!(tone.kind.media().unwrap().as_str(), want.to_str().unwrap());
    // The device choices are this machine's: the first patch on the device, the second left
    // unmapped (not mapped by default).
    let ws = &snap.workspace;
    let machine = r.s.control().machine();
    assert_eq!(
        machine
            .patch_mapping(ws.id, ws.patches[0].id)
            .map(|m| m.device.as_str()),
        Some("Offline")
    );
    assert_eq!(machine.patch_mapping(ws.id, ws.patches[1].id), None);
    assert!(machine.patch_entry(ws.id, ws.patches[1].id).is_some());
}

fn set_autosave_interval(s: &mut OfflineShow, secs: u32) {
    ok_result(&request(
        s,
        Request::SetPreferences {
            autosave_interval: Some(secs),
            log_level: None,
            duplicate_osc_ms: None,
        },
    ));
}

fn rename_in(s: &mut OfflineShow, doc: openlab_core::protocol::DocId, n: u128, name: &str) {
    let id = s.request_id();
    let replies = s.send_doc(
        doc,
        ClientMessage::Command {
            id,
            command: Box::new(Command::SetCueProperty {
                id: show::id(n),
                property: CueProperty::Name { value: name.into() },
            }),
            coalesce: None,
        },
    );
    ok_result(&replies);
}

/// Opens the show `ws`, written beside the rig's, as a second workspace.
fn open_second(r: &mut Rig, ws: &Workspace) -> (openlab_core::protocol::DocId, PathBuf) {
    let path = r.env.show_dir().join(format!("{}.openlab", ws.name));
    write_show(&path, ws);
    let doc =
        r.s.open_doc(DocSource::Open {
            path: path.clone(),
            recovery: Some(RecoveryChoice::Ignore),
            standby: None,
        })
        .unwrap();
    (doc, path)
}

fn has_recovery(r: &Rig, name: &str, path: &Path) -> bool {
    r.env
        .dirs
        .recovery_path(memo_ws(name, &[1]).id, Some(path))
        .exists()
}

#[test]
fn autosave_interval_is_an_app_preference() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let (two, two_path) = open_second(&mut r, &memo_ws("two", &[1]));
    set_autosave_interval(&mut r.s, 5);
    let first = r.s.control().doc_ids()[0];
    rename_in(&mut r.s, first, 1, "edited");
    rename_in(&mut r.s, two, 1, "edited too");
    r.s.settle_docs();
    r.advance(4_999);
    r.s.settle_docs();
    assert!(
        !has_recovery(&r, "one", &r.env.show_path()),
        "not before 5 s"
    );
    assert!(!has_recovery(&r, "two", &two_path));
    r.advance(1);
    r.s.settle_docs();
    assert!(
        has_recovery(&r, "one", &r.env.show_path()),
        "5 s after the edit"
    );
    assert!(
        has_recovery(&r, "two", &two_path),
        "a second workspace follows"
    );
}

#[test]
fn autosave_waits_for_quiet_but_never_longer_than_ten_minutes() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    set_autosave_interval(&mut r.s, 5);
    let recovery = r.env.dirs.recovery_dir();
    // An edit every 2 s, closer together than the 5 s interval.
    for step in 1..=330_u32 {
        rename(&mut r.s, 1, &format!("edit {step}"));
        r.s.settle_docs();
        r.advance(2_000);
        r.s.settle_docs();
        if step * 2 < 600 {
            assert!(names(&recovery).is_empty(), "autosaved at {} s", step * 2);
        }
    }
    assert_eq!(names(&recovery).len(), 1, "one by the ten-minute mark");
}

/// The wall clock is stepped back an hour (NTP, a date change) while the show has unsaved
/// edits: autosaves go on every interval as before, so a crash loses at most one interval.
#[test]
fn a_wall_clock_stepped_back_does_not_stop_autosaves() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let recovery = r.env.dirs.recovery_dir();
    rename(&mut r.s, 1, "edit 0");
    r.s.settle_docs();
    r.clock.advance(-3_600_000);
    for step in 1..=20_u32 {
        r.advance(30_000);
        r.s.settle_docs();
        assert_eq!(
            names(&recovery).len(),
            1,
            "an autosave {} s after the clock went back",
            step * 30
        );
        rename(&mut r.s, 1, &format!("edit {step}"));
        r.s.settle_docs();
    }
    r.advance(30_000);
    r.s.settle_docs();
    assert_eq!(
        recovered_at(&r, memo_ws("one", &[1]).id, &r.env.show_path()),
        "edit 20"
    );
}

/// The wall clock is stepped forward an hour: the edit made just before is autosaved one
/// interval after it, not at once, and the edits after it are paced as before.
#[test]
fn a_wall_clock_stepped_forward_neither_brings_an_autosave_early_nor_storms() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let recovery = r.env.dirs.recovery_dir();
    rename(&mut r.s, 1, "edited");
    r.s.settle_docs();
    r.clock.advance(3_600_000);
    r.s.settle_docs();
    assert!(names(&recovery).is_empty(), "autosaved at the step");
    r.advance(29_999);
    r.s.settle_docs();
    assert!(names(&recovery).is_empty(), "autosaved before the interval");
    r.advance(1);
    r.s.settle_docs();
    assert_eq!(names(&recovery).len(), 1);
    rename(&mut r.s, 1, "edited again");
    r.s.settle_docs();
    r.clock.advance(3_600_000);
    r.advance(29_999);
    r.s.settle_docs();
    let one = memo_ws("one", &[1]).id;
    assert_eq!(
        recovered_at(&r, one, &r.env.show_path()),
        "edited",
        "not before the interval"
    );
    r.advance(1);
    r.s.settle_docs();
    assert_eq!(recovered_at(&r, one, &r.env.show_path()), "edited again");
}

#[test]
fn autosave_on_off_stays_per_workspace() {
    let mut off = memo_ws("one", &[1]);
    off.settings.autosave = false;
    let mut r = saved_rig(off);
    let (two, two_path) = open_second(&mut r, &memo_ws("two", &[1]));
    let first = r.s.control().doc_ids()[0];
    rename_in(&mut r.s, first, 1, "edited");
    rename_in(&mut r.s, two, 1, "edited too");
    r.s.settle_docs();
    r.advance(600_000);
    r.s.settle_docs();
    assert!(!has_recovery(&r, "one", &r.env.show_path()));
    assert!(has_recovery(&r, "two", &two_path));
    // The setting is in the show file: saved, closed and opened again it is still off.
    ok_result(&request(&mut r.s, Request::Save));
    r.s.close_doc(first, false).unwrap();
    let replies = request(&mut r.s, open(&r.env.show_path()));
    ok_result(&replies);
    assert!(!snapshot(&replies).workspace.settings.autosave);
}

#[test]
fn backup_folder_sits_beside_the_workspace() {
    let mut r = rig(memo_ws("Hamlet", &[1]));
    let path = r.env.show_dir().join("Hamlet.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    rename(&mut r.s, 1, "act one");
    r.s.settle_docs();
    r.advance(30_000);
    r.s.settle_docs();
    let folder = r.env.show_dir().join("Hamlet backups");
    assert_eq!(names(&folder).len(), 1, "{:?}", names(&r.env.show_dir()));
    let backup = load_show(&fs::read_to_string(folder.join(&names(&folder)[0])).unwrap())
        .unwrap()
        .workspace;
    assert_eq!(backup.find_cue(id(1)).unwrap().name, "act one");
    // With backups unticked the autosave still protects the workspace and makes none.
    let mut off = memo_ws("Macbeth", &[1]);
    off.settings.backup_automatically = false;
    let mut r = rig(off);
    let path = r.env.show_dir().join("Macbeth.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    rename(&mut r.s, 1, "act one");
    r.s.settle_docs();
    r.advance(30_000);
    r.s.settle_docs();
    assert!(!r.env.show_dir().join("Macbeth backups").exists());
    assert_eq!(names(&r.env.dirs.recovery_dir()).len(), 1);
}

#[test]
fn no_automatic_backup_before_the_first_manual_save() {
    let mut r = rig(memo_ws("Untitled", &[1]));
    rename(&mut r.s, 1, "edited");
    r.s.settle_docs();
    r.advance(120_000);
    r.s.settle_docs();
    assert_eq!(
        names(&r.env.dirs.recovery_dir()).len(),
        1,
        "recovery is kept"
    );
    assert!(names(&r.env.show_dir()).is_empty(), "no backups folder");
    // Saved once: the next autosave backs up.
    let path = r.env.show_dir().join("Untitled.openlab");
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    rename(&mut r.s, 1, "edited again");
    r.s.settle_docs();
    r.advance(120_000);
    r.s.settle_docs();
    assert_eq!(names(&r.env.show_dir().join("Untitled backups")).len(), 1);
}

#[test]
fn back_up_before_saving_one_per_minute() {
    let mut r = rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    ok_result(&request(
        &mut r.s,
        Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        },
    ));
    let folder = r.env.show_dir().join("My Show backups");
    r.advance(300_000);
    rename(&mut r.s, 1, "12:05");
    ok_result(&request(&mut r.s, Request::Save));
    assert_eq!(names(&folder).len(), 1);
    let held = |name: &str| {
        let text = fs::read_to_string(folder.join(name)).unwrap();
        load_show(&text)
            .unwrap()
            .workspace
            .find_cue(id(1))
            .unwrap()
            .name
            .clone()
    };
    assert_eq!(
        held(&names(&folder)[0]),
        "cue 1",
        "the state it was opened in"
    );
    r.advance(30_000);
    rename(&mut r.s, 1, "12:05:30");
    ok_result(&request(&mut r.s, Request::Save));
    let left = names(&folder);
    assert_eq!(left.len(), 1, "one backup for the minute: {left:?}");
    assert_eq!(held(&left[0]), "12:05", "the last one made in it");
}

/// Notes of `kib` KiB: a show of `cues` memos holding them weighs about `cues * kib` KiB.
fn heavy_ws(name: &str, cues: u128, kib: usize) -> Workspace {
    let mut ws = memo_ws(name, &(1..=cues).collect::<Vec<_>>());
    for cue in &mut ws.cue_lists[0].cues {
        cue.notes = "n".repeat(kib * 1024);
    }
    ws
}

/// Whether the doc's snapshot can be sent to the app (one frame).
fn snapshot_sendable(s: &OfflineShow) -> bool {
    let snapshot = Box::new(s.control().snapshot());
    openlab_core::protocol::encode_server(&ServerMessage::Snapshot { snapshot }).is_ok()
}

fn command_result(
    s: &mut OfflineShow,
    command: Command,
    coalesce: Option<&str>,
) -> Result<(), String> {
    let id = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: coalesce.map(str::to_owned),
    });
    match replies.iter().find_map(|m| match m {
        ServerMessage::Result { outcome, .. } => Some(outcome),
        _ => None,
    }) {
        Some(Outcome::Ok(_)) => Ok(()),
        Some(Outcome::Error(e)) if e.code == ErrorCode::CommandRefused => Err(e.message.clone()),
        other => panic!("{other:?}"),
    }
}

fn set_notes(n: u128, notes: String) -> Command {
    Command::SetCueProperty {
        id: show::id(n),
        property: CueProperty::Notes {
            value: notes,
            runs: Vec::new(),
        },
    }
}

/// A show file the app could open but whose snapshot no frame can carry (560 memos with 60 KiB
/// of notes each, 34 MiB) is refused on open with a clear error, and the open workspace stays;
/// one well under the limit opens and its snapshot can be sent.
#[test]
fn a_show_too_large_to_send_to_the_app_is_refused_on_open() {
    let mut r = rig(memo_ws("open", &[1]));
    let big = r.env.show_dir().join("big.openlab");
    // As a hand or another program could write it: a save refuses it.
    let text = format!(
        r#"{{"format_version":{},"workspace":{}}}"#,
        openlab_core::FORMAT_VERSION,
        serde_json::to_string(&heavy_ws("big", 560, 60)).unwrap()
    );
    fs::write(&big, text).unwrap();
    let replies = request(&mut r.s, open(&big));
    let outcome = replies.iter().find_map(|m| match m {
        ServerMessage::Result { outcome, .. } => Some(outcome),
        _ => None,
    });
    match outcome {
        Some(Outcome::Error(e)) => {
            assert_eq!(e.code, ErrorCode::BadShowFile);
            assert!(
                e.message.contains("too large to send to the app"),
                "{}",
                e.message
            );
        }
        other => panic!("opened: {other:?}"),
    }
    assert_eq!(r.s.control().workspace().name, "open");
    let fits = r.env.show_dir().join("fits.openlab");
    write_show(&fits, &heavy_ws("fits", 400, 60));
    ok_result(&request(&mut r.s, open(&fits)));
    assert_eq!(r.s.control().workspace().name, "fits");
    assert!(snapshot_sendable(&r.s));
}

/// Typing long notes into cue after cue of a show near the limit: the edit that would make the
/// snapshot too large to send is refused and changes nothing; the show stays one the app can
/// connect to.
#[test]
fn an_edit_that_would_make_the_snapshot_too_large_is_refused() {
    let mut ws = heavy_ws("edit", 490, 60);
    ws.cue_lists[0]
        .cues
        .extend((1001..=1060).map(|n| cue(n, CueKind::Memo)));
    let mut r = rig(ws);
    let refused = (1001..=1060).find_map(|n| {
        command_result(&mut r.s, set_notes(n, "m".repeat(60 * 1024)), None)
            .err()
            .map(|e| (n, e))
    });
    let (n, message) = refused.expect("every edit was taken");
    assert!(
        message.contains("too large to send to the app"),
        "{message}"
    );
    assert_eq!(r.s.control().workspace().find_cue(id(n)).unwrap().notes, "");
    assert!(snapshot_sendable(&r.s));
    // A shorter value still fits where the long one did not.
    command_result(&mut r.s, set_notes(n, "short".into()), None).unwrap();
}

/// Pasting cues into a show near the limit: the paste that would make the snapshot too large
/// is refused whole (no cue of it is added).
#[test]
fn a_paste_that_would_make_the_snapshot_too_large_is_refused_whole() {
    let mut r = rig(heavy_ws("paste", 470, 60));
    let list = r.s.control().workspace().cue_lists[0].id;
    let clipboard: Vec<_> = (0..15)
        .map(|k| {
            let mut c = cue(2000 + k, CueKind::Memo);
            c.notes = "p".repeat(60 * 1024);
            c
        })
        .collect();
    let mut refused = None;
    for _ in 0..8 {
        let before = r.s.control().workspace().cues().count();
        let paste = Command::PasteClipboard {
            at: openlab_core::Position {
                list,
                parent: None,
                index: 0,
            },
            cues: clipboard.clone(),
            source_dir: None,
        };
        if let Err(e) = command_result(&mut r.s, paste, None) {
            assert_eq!(r.s.control().workspace().cues().count(), before);
            refused = Some(e);
            break;
        }
    }
    let message = refused.expect("every paste was taken");
    assert!(
        message.contains("too large to send to the app"),
        "{message}"
    );
    assert!(snapshot_sendable(&r.s));
}

/// One typing gesture (one coalesce key) into a show filled to the limit: the keystroke that
/// would make the snapshot too large is refused, the gesture's earlier text stays and one undo
/// takes it back; undo and redo of a large delete and the edit it made room for stay within the
/// limit.
#[test]
fn a_refused_keystroke_keeps_the_gesture_and_undo_and_redo_stay_within_the_limit() {
    let mut ws = heavy_ws("undo", 490, 60);
    ws.cue_lists[0]
        .cues
        .extend((1001..=1060).map(|n| cue(n, CueKind::Memo)));
    let mut r = rig(ws);
    let full = (1001..=1060)
        .find(|&n| command_result(&mut r.s, set_notes(n, "m".repeat(60 * 1024)), None).is_err())
        .expect("every edit was taken");
    let keystroke = |k: usize| set_notes(full, "k".repeat(k * 8 * 1024));
    let refused = (1..=8)
        .find(|&k| command_result(&mut r.s, keystroke(k), Some("typing")).is_err())
        .expect("every keystroke was taken");
    assert!(refused > 1, "the first keystroke already did not fit");
    let notes = |s: &OfflineShow, n| s.control().workspace().find_cue(id(n)).unwrap().notes.len();
    assert_eq!(notes(&r.s, full), (refused - 1) * 8 * 1024);
    assert!(snapshot_sendable(&r.s));
    undo_redo(&mut r.s, true);
    assert_eq!(notes(&r.s, full), 0);
    assert_eq!(
        notes(&r.s, full - 1),
        60 * 1024,
        "one undo took only the gesture"
    );
    // A delete frees room an edit then uses; undoing both and redoing both fits throughout.
    command_result(&mut r.s, Command::RemoveCue { id: id(1) }, None).unwrap();
    command_result(&mut r.s, set_notes(full, "d".repeat(60 * 1024)), None).unwrap();
    undo_redo(&mut r.s, true);
    undo_redo(&mut r.s, true);
    assert_eq!(notes(&r.s, 1), 60 * 1024);
    assert_eq!(notes(&r.s, full), 0);
    undo_redo(&mut r.s, false);
    undo_redo(&mut r.s, false);
    assert!(r.s.control().workspace().find_cue(id(1)).is_none());
    assert_eq!(notes(&r.s, full), 60 * 1024);
    assert!(snapshot_sendable(&r.s));
}

fn weight_of(ws: &Workspace) -> usize {
    openlab_core::workspace_weight(ws, usize::MAX).unwrap()
}

/// Memos of notes added to `ws` until it weighs `MAX_WORKSPACE_WEIGHT - room` to the byte, the
/// last of them (id 900_000) with notes to spare.
fn fill_to_within(ws: &mut Workspace, room: usize) {
    let target = openlab_core::MAX_WORKSPACE_WEIGHT - room;
    let memo = |n: u128, kib: usize| {
        let mut c = cue(n, CueKind::Memo);
        c.notes = "n".repeat(kib * 1024);
        c
    };
    let empty = weight_of(ws);
    ws.cue_lists[0].cues.push(memo(800_000, 60));
    let each = weight_of(ws) - empty;
    let more = (target - weight_of(ws)).saturating_sub(64 * 1024) / each;
    ws.cue_lists[0]
        .cues
        .extend((1..=more as u128).map(|n| memo(800_000 + n, 60)));
    ws.cue_lists[0].cues.push(memo(900_000, 0));
    let short = target - weight_of(ws);
    ws.cue_lists[0].cues.last_mut().unwrap().notes = "n".repeat(short);
    assert_eq!(weight_of(ws), target);
}

/// 200 Audio cues on `sfx/hit.wav` in a fresh folder A, and how much the workspace grows when a
/// Save As into another folder re-spells their references (to the file's whole path).
fn relative_audio_cues() -> (tempfile::TempDir, Workspace, usize) {
    let a = tempfile::tempdir().unwrap();
    fs::create_dir_all(a.path().join("sfx")).unwrap();
    let sound = a.path().join("sfx").join("hit.wav");
    fs::copy(wav(&dc(800, 0.5)), &sound).unwrap();
    let mut ws = workspace((1..=200).map(|n| audio(n, &sound, 0)).collect());
    ws.settings.copy_media_on_add = false;
    let mut respelled = ws.clone();
    let whole = sound.to_string_lossy().replace('\\', "/");
    for (relative, whole_path) in [(&mut ws, "sfx/hit.wav"), (&mut respelled, whole.as_str())] {
        for c in &mut relative.cue_lists[0].cues {
            if let CueKind::Audio { media, .. } = &mut c.kind {
                *media = Some(MediaRef::new(whole_path));
            }
        }
    }
    let grows = weight_of(&respelled) - weight_of(&ws);
    (a, ws, grows)
}

/// A show near the limit whose relative media references, re-spelled for a Save As into another
/// folder, would take it past: the Save As fails with the reason and writes nothing there; the
/// show stays where it was, its file and its references as they were, and its snapshot reaches
/// the app.
#[test]
fn a_save_as_that_would_pass_the_limit_fails_and_leaves_the_show_where_it_was() {
    let (a, mut ws, grows) = relative_audio_cues();
    fill_to_within(&mut ws, grows / 2);
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let before = fs::read(&a_show).unwrap();
    let mut r = rig_with(ws, Some(a_show.clone()), None);
    r.s.settle_media();
    let b = tempfile::tempdir().unwrap();
    let b_show = b.path().join("copy.openlab");
    let replies = request(
        &mut r.s,
        Request::SaveAs {
            path: b_show.to_string_lossy().into_owned(),
        },
    );
    match outcome(&replies) {
        Outcome::Error(e) => assert!(
            e.message.contains("too large to send to the app"),
            "{}",
            e.message
        ),
        Outcome::Ok(_) => panic!(
            "saved: {:?}",
            load_show(&fs::read_to_string(&b_show).unwrap()).err()
        ),
    }
    assert!(!b_show.exists(), "a file was written in the new folder");
    assert_eq!(fs::read(&a_show).unwrap(), before, "the show's own file");
    let doc = r.s.control().doc_ids()[0];
    let view = r.s.control().doc(doc).unwrap();
    assert_eq!(view.show_path(), Some(a_show.as_path()));
    assert_eq!(media_of(view.workspace(), 1), "sfx/hit.wav");
    assert!(snapshot_sendable(&r.s));
}

/// The same Save As fits as it began, but an edit made while it is written leaves no room for
/// the re-spelling: the file is saved, the live references are not re-spelled (an error says
/// why, and the cues show their files missing from the new folder), and the show stays one the
/// app can connect to.
#[test]
fn a_re_spelling_that_would_pass_the_limit_after_an_edit_during_a_save_as_is_refused() {
    let (a, mut ws, grows) = relative_audio_cues();
    ws.cue_lists[0].cues.push(cue(900_001, CueKind::Memo));
    fill_to_within(&mut ws, grows + 3000);
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    r.s.settle_media();
    r.s.take_outbound();
    let b = tempfile::tempdir().unwrap();
    let b_show = b.path().join("copy.openlab");
    let mut replies = start_save_as(&mut r.s, &b_show);
    command_result(&mut r.s, set_notes(900_001, "e".repeat(grows + 1000)), None).unwrap();
    r.s.settle_docs();
    let answers: Vec<ServerMessage> = std::iter::from_fn(|| replies.try_recv().ok()).collect();
    ok_result(&answers);
    assert!(load_show(&fs::read_to_string(&b_show).unwrap()).is_ok());
    let out = r.s.take_outbound();
    assert!(
        error_logs(&out).iter().any(|l| l.contains("too large")),
        "{:?}",
        error_logs(&out)
    );
    let ws = r.s.control().workspace();
    assert_eq!(media_of(ws, 1), "sfx/hit.wav");
    assert!(openlab_core::workspace_weight(ws, openlab_core::MAX_WORKSPACE_WEIGHT).is_some());
    assert!(snapshot_sendable(&r.s));
}

/// A Save As into another folder whose re-spelled references leave the show just under the
/// limit: the move is taken up as the writer thread prepared it, and the show is weighed as it
/// is now, not as it was before the move: an edit that would pass the limit by what the
/// re-spelling added is refused, and the snapshot still reaches the app.
#[test]
fn after_a_save_as_moves_the_show_an_edit_is_weighed_with_its_re_spelled_references() {
    let (a, mut ws, grows) = relative_audio_cues();
    ws.cue_lists[0].cues.push(cue(900_001, CueKind::Memo));
    fill_to_within(&mut ws, grows + 3000);
    let a_show = a.path().join("show.openlab");
    write_show(&a_show, &ws);
    let mut r = rig_with(ws, Some(a_show), None);
    r.s.settle_media();
    let b = tempfile::tempdir().unwrap();
    let b_show = b.path().join("copy.openlab");
    let replies = request(
        &mut r.s,
        Request::SaveAs {
            path: b_show.to_string_lossy().into_owned(),
        },
    );
    ok_result(&replies);
    let doc = r.s.control().doc_ids()[0];
    let view = r.s.control().doc(doc).unwrap();
    assert_eq!(view.moves_taken_up(), 1);
    assert_ne!(media_of(view.workspace(), 1), "sfx/hit.wav");
    // Fits the room the show had before the move, not the room it has after it.
    let refused = command_result(&mut r.s, set_notes(900_001, "e".repeat(4000)), None)
        .expect_err("an edit past the limit was taken");
    assert!(
        refused.contains("too large to send to the app"),
        "{refused}"
    );
    assert!(snapshot_sendable(&r.s));
}

fn undo_redo(s: &mut OfflineShow, undo: bool) {
    let id = s.request_id();
    let message = if undo {
        ClientMessage::Undo { id }
    } else {
        ClientMessage::Redo { id }
    };
    ok_result(&s.send(message));
}

/// The name of cue 1 in the recovery file of the rig's first doc, if it has one.
fn recovered_name(r: &Rig) -> Option<String> {
    let doc = r.s.control();
    let id = doc.workspace().id;
    let path = doc
        .doc(doc.doc_ids()[0])
        .unwrap()
        .show_path()
        .map(Path::to_path_buf);
    let file = r.env.dirs.recovery_path(id, path.as_deref());
    file.exists().then(|| match &path {
        Some(path) => recovered_at(r, id, path),
        None => {
            let text = fs::read_to_string(&file).unwrap();
            let ws = load_show(&text).unwrap().workspace;
            ws.find_cue(self::id(1)).unwrap().name.clone()
        }
    })
}

/// A show edited and saved, closed and opened again counts its edits from 1 again: an edit then
/// is autosaved, and kept at quit, though the first opening saved a higher count. The same with
/// a restored autosave, after a Save As, and for a copy of the file with the same workspace id.
#[test]
fn a_show_saved_closed_and_opened_again_is_autosaved_from_its_first_edit() {
    let mut r = saved_rig(memo_ws("one", &[1]));
    let path = r.env.show_path();
    for n in 0..5 {
        rename(&mut r.s, 1, &format!("edit {n}"));
    }
    ok_result(&request(&mut r.s, Request::Save));
    let blank = r.s.open_doc(DocSource::New).unwrap();
    let first = r.s.control().doc_ids()[0];
    r.s.close_doc(first, false).unwrap();

    // Opened again: one edit, autosaved when due.
    ok_result(&request(&mut r.s, open(&path)));
    assert!(!r.s.control().doc_ids().contains(&blank));
    rename(&mut r.s, 1, "after reopening");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    assert_eq!(recovered_name(&r).as_deref(), Some("after reopening"));

    // Saved elsewhere, closed and opened there: the same.
    let moved = r.env.show_dir().join("moved.openlab");
    save_as(&mut r.s, &moved);
    ok_result(&request(&mut r.s, Request::New {}));
    ok_result(&request(&mut r.s, open(&moved)));
    rename(&mut r.s, 1, "after save as");
    r.s.tick();
    r.advance(30_000);
    r.s.settle_docs();
    assert_eq!(recovered_name(&r).as_deref(), Some("after save as"));
    ok_result(&request(&mut r.s, Request::Save));

    // A copy of the file (the same workspace id), opened once the other is closed, and at quit.
    let copy = r.env.show_dir().join("copy.openlab");
    fs::copy(&moved, &copy).unwrap();
    ok_result(&request(&mut r.s, Request::New {}));
    ok_result(&request(&mut r.s, open(&copy)));
    rename(&mut r.s, 1, "at quit");
    assert_eq!(recovered_name(&r), None);
    r.s.shutdown();
    let id = memo_ws("one", &[1]).id;
    assert_eq!(recovered_at(&r, id, &copy), "at quit");
}
