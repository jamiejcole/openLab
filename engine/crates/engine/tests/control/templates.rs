// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Workspace templates through the control loop on the offline driver: list, save, new from,
//! default, rename and delete, with the Templates folder and the settings in a temp folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::common::{Env, env};
use crate::show::device::device;
use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, DocId, ErrorCode, OkBody, Outcome, Request, ResultData, ServerMessage,
    TransportAction, WireWarning,
};
use openlab_core::{
    Command, CueKind, CueList, CueProperty, MediaRef, PatchMapping, Workspace, load_show, save_show,
};
#[cfg(unix)]
use openlab_engine::control::SaveHook;
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{ControlConfig, DocHook, Flow, Inbox, reply_channel};
use openlab_engine::persist::load_machine_settings_checked;

/// A hook a test can make block, on the worker that runs it.
#[derive(Clone, Default)]
struct Gate {
    armed: Arc<AtomicBool>,
    entered: Arc<AtomicBool>,
    open: Arc<(Mutex<bool>, Condvar)>,
}

impl Gate {
    fn hook(&self) -> DocHook {
        let gate = self.clone();
        DocHook(Arc::new(move || {
            if gate.armed.load(Ordering::SeqCst) {
                gate.entered.store(true, Ordering::SeqCst);
                let (open, changed) = &*gate.open;
                let mut open = open.lock().unwrap();
                while !*open {
                    open = changed.wait(open).unwrap();
                }
            }
        }))
    }

    fn release(&self) {
        self.armed.store(false, Ordering::SeqCst);
        *self.open.0.lock().unwrap() = true;
        self.open.1.notify_all();
    }
}

/// Releases the workers a test held, so a failing assertion leaves none waiting.
struct Release(Vec<Gate>);

impl Drop for Release {
    fn drop(&mut self) {
        for gate in &self.0 {
            gate.release();
        }
    }
}

struct Rig {
    s: OfflineShow,
    env: Env,
}

fn mixer4() -> openlab_audio::MixerConfig {
    let mut m = mixer_config();
    m.output_channels = 4;
    m
}

fn rig_tweak(ws: Workspace, env: Env, tweak: impl FnOnce(&mut ControlConfig)) -> Rig {
    let mut c = config(&ws);
    c.devices = vec![device("Offline", 4)];
    c.app_dirs = Some(env.dirs.clone());
    let (loaded, writable) = load_machine_settings_checked(&env.dirs);
    c.machine = loaded.settings;
    c.machine_writable = writable;
    tweak(&mut c);
    let mut s = OfflineShow::new(ws, mixer4(), c).unwrap();
    s.settle_media();
    Rig { s, env }
}

fn rig(ws: Workspace) -> Rig {
    rig_tweak(ws, env(), |_| {})
}

fn memos(cues: &[u128]) -> Workspace {
    workspace(cues.iter().map(|&n| cue(n, CueKind::Memo)).collect())
}

fn folder(r: &Rig) -> PathBuf {
    r.env.dirs.templates_dir()
}

fn file(r: &Rig, name: &str) -> PathBuf {
    folder(r).join(format!("{name}.openlab"))
}

/// Puts a template on disk as another run of the engine would have left it.
fn put(r: &Rig, name: &str, ws: &Workspace) {
    fs::create_dir_all(folder(r)).unwrap();
    fs::write(file(r, name), save_show(ws).unwrap()).unwrap();
}

fn request(s: &mut OfflineShow, request: Request) -> Outcome {
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request { id, request });
    assert_eq!(s.stalls(), 0, "a worker did not answer in time");
    result_of(replies)
}

fn result_of(replies: Vec<ServerMessage>) -> Outcome {
    replies
        .into_iter()
        .find_map(|m| match m {
            ServerMessage::Result { outcome, .. } => Some(outcome),
            _ => None,
        })
        .expect("no result")
}

fn ok(outcome: Outcome) -> Option<ResultData> {
    match outcome {
        Outcome::Ok(OkBody { data, .. }) => data,
        Outcome::Error(e) => panic!("{e:?}"),
    }
}

fn code(outcome: Outcome) -> ErrorCode {
    match outcome {
        Outcome::Error(e) => e.code,
        Outcome::Ok(ok) => panic!("{ok:?}"),
    }
}

fn save_as_template(r: &mut Rig, name: &str, replace: bool) -> Outcome {
    request(
        &mut r.s,
        Request::SaveTemplate {
            name: name.into(),
            replace,
        },
    )
}

fn set_default(r: &mut Rig, name: Option<&str>) -> Outcome {
    request(
        &mut r.s,
        Request::SetDefaultTemplate {
            name: name.map(str::to_owned),
        },
    )
}

/// `(name, valid)` of every template, and the default.
fn listing(r: &mut Rig) -> (Vec<(String, bool)>, Option<String>) {
    match ok(request(&mut r.s, Request::ListTemplates)) {
        Some(ResultData::Templates(list)) => {
            assert_eq!(Path::new(&list.folder), folder(r));
            (
                list.templates
                    .into_iter()
                    .map(|t| (t.name, t.valid))
                    .collect(),
                list.default,
            )
        }
        other => panic!("{other:?}"),
    }
}

fn names(r: &mut Rig) -> Vec<String> {
    listing(r).0.into_iter().map(|t| t.0).collect()
}

fn opened(outcome: Outcome) -> DocId {
    match ok(outcome) {
        Some(ResultData::Opened { doc }) => doc,
        other => panic!("{other:?}"),
    }
}

/// Opens a workspace with `new` or `new_from_template`, closing the others so that the
/// first doc's accessors show it.
fn open_new(r: &mut Rig, how: Request) -> DocId {
    let doc = opened(request(&mut r.s, how));
    for other in r.s.control().doc_ids() {
        if other != doc {
            r.s.close_doc(other, true).unwrap();
        }
    }
    r.s.settle_media();
    doc
}

fn from(name: &str) -> Request {
    Request::NewFromTemplate {
        name: Some(name.into()),
    }
}

fn warnings_of(r: &Rig, doc: DocId) -> Vec<WireWarning> {
    r.s.control().doc(doc).unwrap().warnings().to_vec()
}

fn told_unavailable(r: &Rig, doc: DocId, name: &str) -> bool {
    warnings_of(r, doc).iter().any(|w| {
        matches!(w, WireWarning::Notice { code, message, .. }
            if code == "template_unavailable" && message.contains(name))
    })
}

fn cue_count(r: &Rig, doc: DocId) -> usize {
    r.s.control().doc(doc).unwrap().workspace().cues().count()
}

fn command(r: &mut Rig, command: Command) {
    let id = r.s.request_id();
    let replies = r.s.send(ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    });
    ok(result_of(replies));
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.push(path);
            }
        }
    }
    // The settings are written on their own thread, at any moment.
    found.retain(|p| !p.to_string_lossy().contains("settings.json"));
    found.sort();
    found
}

#[test]
fn flow_1_save_and_reuse() {
    let path = wav(&dc(48_000, 0.5));
    let mut ws = workspace(vec![audio(1, &path, 0), cue(2, CueKind::Memo)]);
    ws.cue_lists.push(CueList {
        id: openlab_core::CueListId(uuid::Uuid::from_u128(901)),
        name: "Second".into(),
        ..ws.cue_lists[0].clone()
    });
    ws.cue_lists[1].cues = vec![cue(3, CueKind::Memo)];
    ws.settings.cue_templates.insert(
        "memo".into(),
        openlab_core::Cue {
            pre_wait: 2.5,
            ..cue(4, CueKind::Memo)
        },
    );
    let env = env();
    let show = env.show_path();
    let mut r = rig_tweak(ws.clone(), env, |_| {});
    ok(request(
        &mut r.s,
        Request::SetPatchMapping {
            patch: patch_id(),
            mapping: Some(PatchMapping {
                device: "Offline".into(),
                channels: vec![2, 3],
                system: false,
            }),
        },
    ));
    ok(request(
        &mut r.s,
        Request::SaveAs {
            path: show.to_string_lossy().into_owned(),
        },
    ));
    // Unsaved edits.
    command(
        &mut r,
        Command::SetCueProperty {
            id: id(2),
            property: CueProperty::Name {
                value: "edited".into(),
            },
        },
    );
    let doc = r.s.control().doc_ids()[0];
    let document = |r: &Rig| r.s.control().doc(doc).unwrap().snapshot().document;
    let before = (document(&r), r.s.control().revision());
    let show_files = files_under(&r.env.show_dir());
    let recovery = files_under(&r.env.dirs.recovery_dir());
    let text = fs::read(&show).unwrap();

    ok(save_as_template(&mut r, "Tour", false));

    assert_eq!((document(&r), r.s.control().revision()), before);
    assert!(before.0.dirty && before.0.can_undo);
    assert_eq!(files_under(&r.env.show_dir()), show_files);
    assert_eq!(files_under(&r.env.dirs.recovery_dir()), recovery);
    assert_eq!(fs::read(&show).unwrap(), text);
    let template = load_show(&fs::read_to_string(file(&r, "Tour")).unwrap())
        .unwrap()
        .workspace;
    assert_ne!(template.id, ws.id);
    assert!(!template.show_mode);

    let new = open_new(&mut r, from("Tour"));
    let snapshot = r.s.control().doc(new).unwrap().snapshot();
    assert_eq!(snapshot.document.path, None);
    assert!(!snapshot.document.dirty && !snapshot.document.can_undo);
    let got = &snapshot.workspace;
    assert_eq!(got.name, Workspace::UNTITLED);
    assert!(got.id != ws.id && got.id != template.id);
    assert_eq!(got.cue_lists, template.cue_lists);
    assert_eq!(got.cue_lists.len(), 2);
    assert_eq!(got.find_cue(id(2)).unwrap().name, "edited");
    assert_eq!(got.settings.cue_templates["memo"].pre_wait, 2.5);
    assert_eq!(got.settings.osc_access, ws.settings.osc_access);
    // The patch plays on the same device outputs.
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.s.run(2000);
    assert!(r.s.channel(0).iter().all(|&x| x == 0.0));
    assert!(first_nonzero(&r.s.channel(2)).is_some());
    // And this machine remembers it for the new workspace.
    let workspace = got.id;
    drop(r.s);
    let settings = load_machine_settings_checked(&r.env.dirs).0.settings;
    assert_eq!(
        settings
            .patch_mapping(workspace, patch_id())
            .unwrap()
            .channels,
        vec![2, 3]
    );
}

#[test]
fn flow_2_replace_and_names() {
    let mut r = rig(memos(&[1]));
    ok(save_as_template(&mut r, "Tour", false));
    let first = fs::read(file(&r, "Tour")).unwrap();
    command(
        &mut r,
        Command::RenameWorkspace {
            name: "changed".into(),
        },
    );
    for name in ["Tour", "TOUR", "tour"] {
        assert_eq!(
            code(save_as_template(&mut r, name, false)),
            ErrorCode::AlreadyExists
        );
    }
    assert_eq!(fs::read(file(&r, "Tour")).unwrap(), first);
    ok(save_as_template(&mut r, "tour", true));
    assert_ne!(fs::read(file(&r, "Tour")).unwrap(), first);
    assert_eq!(names(&mut r), ["Tour"]);
    for name in ["", "a/b", "..", "nul"] {
        assert_eq!(
            code(save_as_template(&mut r, name, true)),
            ErrorCode::BadRequest,
            "{name:?}"
        );
    }
}

#[test]
fn flow_3_default() {
    let mut r = rig(memos(&[1, 2]));
    ok(save_as_template(&mut r, "Tour", false));
    ok(set_default(&mut r, Some("TOUR")));
    assert_eq!(listing(&mut r).1.as_deref(), Some("Tour"));
    let doc = open_new(&mut r, Request::New {});
    assert_eq!(cue_count(&r, doc), 2);
    assert!(warnings_of(&r, doc).is_empty());
    assert!(!r.s.control().is_unsaved());
    // Blank stays reachable while there is a default.
    let blank = open_new(&mut r, Request::NewFromTemplate { name: None });
    assert_eq!(cue_count(&r, blank), 0);
    ok(set_default(&mut r, None));
    assert_eq!(listing(&mut r).1, None);
    let doc = open_new(&mut r, Request::New {});
    assert_eq!(cue_count(&r, doc), 0);
    // The choice is in the settings file for the next run.
    ok(set_default(&mut r, Some("Tour")));
    drop(r.s);
    let settings = load_machine_settings_checked(&r.env.dirs).0.settings;
    assert_eq!(settings.default_template.as_deref(), Some("Tour"));
}

#[test]
fn flow_4_default_gone_while_a_cue_plays() {
    let path = wav(&dc(48_000 * 4, 0.5));
    let mut r = rig(workspace(vec![audio(1, &path, 0)]));
    put(&r, "Tour", &memos(&[5]));
    ok(set_default(&mut r, Some("Tour")));
    let playing = r.s.control().doc_ids()[0];
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.s.run(500);
    fs::remove_file(file(&r, "Tour")).unwrap();

    let doc = opened(request(&mut r.s, Request::New {}));

    assert_eq!(cue_count(&r, doc), 0);
    assert!(told_unavailable(&r, doc, "Tour"));
    assert_eq!(r.s.control().doc_ids(), [playing, doc]);
    let before = r.s.channel(0).len();
    r.s.run(500);
    assert!(r.s.channel(0)[before..].iter().all(|&x| x != 0.0));
    assert_eq!(listing(&mut r).1.as_deref(), Some("Tour"), "kept");
}

#[test]
fn a_default_that_cannot_be_read_gives_a_blank_workspace_and_keeps_the_choice() {
    let mut r = rig(memos(&[1]));
    let good = save_show(&memos(&[5])).unwrap();
    let outside = r.env.show_dir().join("outside.openlab");
    fs::write(&outside, &good).unwrap();
    fs::create_dir_all(folder(&r)).unwrap();
    let path = file(&r, "Tour");
    type Make<'a> = Box<dyn Fn(&Path) + 'a>;
    #[cfg_attr(not(unix), expect(unused_mut))]
    let mut kinds: Vec<(&str, Make)> = vec![
        ("damaged", Box::new(|p| fs::write(p, "{ no").unwrap())),
        ("not text", Box::new(|p| fs::write(p, [0xff, 0]).unwrap())),
        (
            "oversized",
            Box::new(|p| {
                let file = fs::File::create(p).unwrap();
                file.set_len(openlab_core::MAX_SHOW_FILE_BYTES as u64 + 1)
                    .unwrap();
            }),
        ),
        ("a folder", Box::new(|p| fs::create_dir(p).unwrap())),
    ];
    #[cfg(unix)]
    {
        // A link to a good show outside the folder is not followed.
        kinds.push((
            "a link",
            Box::new(|p| std::os::unix::fs::symlink(&outside, p).unwrap()),
        ));
        kinds.push((
            "a FIFO",
            Box::new(|p| {
                let made = std::process::Command::new("mkfifo").arg(p).status();
                assert!(made.unwrap().success());
            }),
        ));
    }
    for (what, make) in kinds {
        fs::write(&path, &good).unwrap();
        ok(set_default(&mut r, Some("Tour")));
        fs::remove_file(&path).unwrap();
        make(&path);

        let doc = opened(request(&mut r.s, Request::New {}));

        assert_eq!(cue_count(&r, doc), 0, "{what}");
        assert!(told_unavailable(&r, doc, "Tour"), "{what}");
        r.s.close_doc(doc, true).unwrap();
        // Named explicitly it is an error, and nothing opens.
        let open = r.s.control().doc_ids();
        let refused = code(request(&mut r.s, from("Tour")));
        assert!(
            matches!(refused, ErrorCode::Io | ErrorCode::BadShowFile),
            "{what}: {refused:?}"
        );
        assert_eq!(r.s.control().doc_ids(), open, "{what}");
        assert_eq!(listing(&mut r).1.as_deref(), Some("Tour"), "{what}");
        if path.symlink_metadata().unwrap().is_dir() {
            fs::remove_dir(&path).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
    }
    assert_eq!(fs::read_to_string(&outside).unwrap(), good);
}

#[test]
fn a_default_on_a_stuck_volume_opens_blank_after_the_timeout_and_then_at_once() {
    let gate = Gate::default();
    let time = ProbeTime::new();
    let env = env();
    let hook = gate.hook();
    let clock = time.clock();
    let mut r = rig_tweak(memos(&[1]), env, |c| {
        c.doc_hook = Some(hook);
        c.stall_clock = clock;
    });
    let _release = Release(vec![gate.clone()]);
    put(&r, "Tour", &memos(&[5, 6]));
    ok(set_default(&mut r, Some("Tour")));
    gate.armed.store(true, Ordering::SeqCst);

    let id = r.s.request_id();
    let advanced = AtomicBool::new(false);
    let replies = r.s.send_until(
        ClientMessage::Request {
            id,
            request: Request::New {},
        },
        |c| {
            if gate.entered.load(Ordering::SeqCst) && !advanced.swap(true, Ordering::SeqCst) {
                time.advance(Duration::from_secs(21));
            }
            c.doc_ids().len() == 2
        },
    );
    let doc = opened(result_of(replies));
    assert_eq!(cue_count(&r, doc), 0);
    assert!(told_unavailable(&r, doc, "Tour"));
    r.s.close_doc(doc, true).unwrap();

    // The first read is still stuck: the next New does not try another, which would now
    // succeed.
    gate.armed.store(false, Ordering::SeqCst);
    let again = opened(request(&mut r.s, Request::New {}));
    assert!(told_unavailable(&r, again, "Tour"));
    assert_eq!(cue_count(&r, again), 0, "nothing was read");
    r.s.close_doc(again, true).unwrap();

    // The volume answers: the default is read again.
    gate.release();
    assert!(r.s.wait_for(|c| c.stuck_doc_workers() == 0));
    let doc = opened(request(&mut r.s, Request::New {}));
    assert_eq!(cue_count(&r, doc), 2);
}

#[test]
fn a_stuck_listing_holds_up_no_open_and_times_out() {
    let gate = Gate::default();
    let time = ProbeTime::new();
    let env = env();
    let hook = gate.hook();
    let clock = time.clock();
    let mut r = rig_tweak(memos(&[1]), env, |c| {
        c.template_hook = Some(hook);
        c.stall_clock = clock;
    });
    let _release = Release(vec![gate.clone()]);
    put(&r, "Tour", &memos(&[5]));
    let show = r.env.show_path();
    fs::write(&show, save_show(&memos(&[7, 8])).unwrap()).unwrap();
    gate.armed.store(true, Ordering::SeqCst);

    let (tx, mut listed) = openlab_engine::control::reply_channel();
    let id = r.s.request_id();
    let message = ClientMessage::Request {
        id,
        request: Request::ListTemplates,
    };
    r.s.control_mut()
        .handle(openlab_engine::control::Inbox::Client { message, reply: tx });
    assert!(r.s.wait_for(|_| gate.entered.load(Ordering::SeqCst)));

    let id = r.s.request_id();
    let replies = r.s.send_until(
        ClientMessage::Request {
            id,
            request: Request::Open {
                path: show.to_string_lossy().into_owned(),
                recovery: None,
                standby: None,
            },
        },
        |c| c.doc_ids().len() == 2,
    );
    opened(result_of(replies));
    assert!(listed.try_recv().is_err(), "still listing");

    gate.armed.store(false, Ordering::SeqCst);
    time.advance(Duration::from_secs(21));
    assert!(r.s.wait_for(|c| c.docs_busy() == 0));
    let answer = std::iter::from_fn(|| listed.try_recv().ok()).collect();
    assert_eq!(code(result_of(answer)), ErrorCode::Io);
    // A fresh thread takes the next one.
    assert_eq!(names(&mut r), ["Tour"]);
}

#[test]
fn flow_5_a_damaged_template_is_listed_invalid_and_can_be_deleted() {
    let mut r = rig(memos(&[1]));
    put(&r, "Good", &memos(&[5]));
    fs::write(file(&r, "Bad"), "garbage").unwrap();
    assert_eq!(
        listing(&mut r).0,
        [("Bad".to_owned(), false), ("Good".to_owned(), true)]
    );
    assert_eq!(
        code(set_default(&mut r, Some("Bad"))),
        ErrorCode::BadShowFile
    );
    assert_eq!(code(set_default(&mut r, Some("Gone"))), ErrorCode::NotFound);
    assert_eq!(listing(&mut r).1, None);
    assert_eq!(code(request(&mut r.s, from("Bad"))), ErrorCode::BadShowFile);
    ok(request(
        &mut r.s,
        Request::DeleteTemplate { name: "Bad".into() },
    ));
    assert_eq!(names(&mut r), ["Good"]);
    let doc = open_new(&mut r, from("good"));
    assert_eq!(cue_count(&r, doc), 1);
}

#[test]
fn flow_6_rename_and_delete_follow_the_default() {
    let mut r = rig(memos(&[1]));
    ok(save_as_template(&mut r, "One", false));
    ok(save_as_template(&mut r, "Two", false));
    ok(set_default(&mut r, Some("One")));
    let rename = |r: &mut Rig, name: &str, new_name: &str| {
        request(
            &mut r.s,
            Request::RenameTemplate {
                name: name.into(),
                new_name: new_name.into(),
            },
        )
    };
    let two = fs::read(file(&r, "Two")).unwrap();
    for taken in ["Two", "TWO"] {
        assert_eq!(code(rename(&mut r, "One", taken)), ErrorCode::AlreadyExists);
    }
    assert_eq!(fs::read(file(&r, "Two")).unwrap(), two);
    ok(rename(&mut r, "One", "Uno"));
    assert_eq!(listing(&mut r).1.as_deref(), Some("Uno"));
    ok(rename(&mut r, "uno", "UNO"));
    assert_eq!(names(&mut r), ["Two", "UNO"]);
    assert_eq!(listing(&mut r).1.as_deref(), Some("UNO"));
    assert_eq!(code(rename(&mut r, "One", "Three")), ErrorCode::NotFound);
    let delete =
        |r: &mut Rig, name: &str| request(&mut r.s, Request::DeleteTemplate { name: name.into() });
    ok(delete(&mut r, "uno"));
    assert_eq!(listing(&mut r), (vec![("Two".to_owned(), true)], None));
    assert_eq!(code(delete(&mut r, "UNO")), ErrorCode::NotFound);
}

#[test]
fn flow_7_media_stays_where_it_is() {
    let env = env();
    let audio_file = env.show_dir().join("tone.wav");
    fs::copy(wav(&dc(48_000, 0.5)), &audio_file).unwrap();
    let mut cue_ = audio(1, &audio_file, 0);
    if let CueKind::Audio { media, .. } = &mut cue_.kind {
        *media = Some(MediaRef::new("tone.wav"));
    }
    let show = env.show_path();
    let ws = workspace(vec![cue_]);
    fs::write(&show, save_show(&ws).unwrap()).unwrap();
    let path = show.clone();
    let mut r = rig_tweak(ws, env, |c| c.show_path = Some(path));

    ok(save_as_template(&mut r, "Tour", false));
    let doc = open_new(&mut r, from("Tour"));

    let media = |r: &Rig, doc| {
        let ws = r.s.control().doc(doc).unwrap().workspace();
        openlab_core::media_of_cues(ws)[0].1.clone()
    };
    assert_eq!(Path::new(media(&r, doc).as_str()), audio_file);
    assert_eq!(files_under(&folder(&r)), [file(&r, "Tour")], "no copy");
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.s.run(2000);
    assert!(first_nonzero(&r.s.channel(0)).is_some());

    // Moved: broken in the next one; relink finds it.
    r.s.transport(TransportAction::HardStopAll);
    r.s.run(500);
    let moved = r.env.root.path().join("moved");
    fs::create_dir(&moved).unwrap();
    fs::rename(&audio_file, moved.join("tone.wav")).unwrap();
    let doc = open_new(&mut r, from("Tour"));
    let broken = |r: &Rig, doc| {
        !r.s.control()
            .doc(doc)
            .unwrap()
            .snapshot()
            .problems
            .is_empty()
    };
    assert!(broken(&r, doc));
    ok(request(
        &mut r.s,
        Request::Relink {
            folder: moved.to_string_lossy().into_owned(),
            preview: false,
        },
    ));
    r.s.settle_media();
    assert!(!broken(&r, doc));
}

#[test]
fn flow_9_saving_a_template_changes_nothing_that_plays() {
    let path = wav(&dc(48_000 * 4, 0.5));
    let mut r = rig(workspace(vec![audio(1, &path, 0)]));
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.s.run(500);
    ok(save_as_template(&mut r, "Tour", false));
    r.s.run(500);
    let out = r.s.channel(0);
    let start = first_nonzero(&out).unwrap();
    assert!(out[start..].iter().all(|&x| x == out[start]));
}

#[test]
fn no_name_reaches_outside_the_templates_folder() {
    let mut r = rig(memos(&[1]));
    put(&r, "Tour", &memos(&[5]));
    let victim = r.env.dirs.templates_dir().with_file_name("victim.openlab");
    fs::write(&victim, save_show(&memos(&[9])).unwrap()).unwrap();
    let bytes = fs::read(&victim).unwrap();
    let before = files_under(r.env.root.path());
    let absolute = victim.with_extension("").to_string_lossy().into_owned();
    for bad in [
        "../victim",
        "..\\victim",
        absolute.as_str(),
        "x/../../victim",
        "..\u{2215}victim",
        "..\u{FF0F}victim",
        "CON",
        "com1.x",
        ".hidden",
        "victim:stream",
        "a\0b",
    ] {
        let name = || bad.to_owned();
        for request_ in [
            Request::SaveTemplate {
                name: name(),
                replace: true,
            },
            from(bad),
            Request::RenameTemplate {
                name: name(),
                new_name: "Taken".into(),
            },
            Request::RenameTemplate {
                name: "Tour".into(),
                new_name: name(),
            },
            Request::DeleteTemplate { name: name() },
            Request::SetDefaultTemplate { name: Some(name()) },
        ] {
            let what = format!("{request_:?}");
            assert_eq!(
                code(request(&mut r.s, request_)),
                ErrorCode::BadRequest,
                "{what}"
            );
        }
    }
    assert_eq!(files_under(r.env.root.path()), before);
    assert_eq!(fs::read(&victim).unwrap(), bytes);
}

#[test]
fn a_failed_save_leaves_the_old_template_whole() {
    let full = Arc::new(AtomicBool::new(false));
    let fault = Arc::clone(&full);
    let mut r = rig_tweak(memos(&[1]), env(), |c| c.template_write_fault = Some(fault));
    ok(save_as_template(&mut r, "Tour", false));
    let before = (
        files_under(&folder(&r)),
        fs::read(file(&r, "Tour")).unwrap(),
    );
    let after = |r: &Rig| (files_under(&folder(r)), fs::read(file(r, "Tour")).unwrap());
    command(&mut r, Command::RenameWorkspace { name: "new".into() });

    full.store(true, Ordering::SeqCst);
    assert_eq!(code(save_as_template(&mut r, "Tour", true)), ErrorCode::Io);
    assert_eq!(
        code(save_as_template(&mut r, "Other", false)),
        ErrorCode::Io
    );
    assert_eq!(after(&r), before);

    full.store(false, Ordering::SeqCst);
    let mut read_only = fs::metadata(file(&r, "Tour")).unwrap().permissions();
    read_only.set_readonly(true);
    fs::set_permissions(file(&r, "Tour"), read_only).unwrap();
    assert_eq!(code(save_as_template(&mut r, "Tour", true)), ErrorCode::Io);
    assert_eq!(after(&r), before);
}

#[test]
fn a_default_cannot_be_chosen_where_settings_cannot_be_written() {
    let env = env();
    let mut r = rig_tweak(memos(&[1]), env, |c| c.machine_writable = false);
    put(&r, "Tour", &memos(&[5]));
    assert_eq!(code(set_default(&mut r, Some("Tour"))), ErrorCode::Io);
    assert_eq!(listing(&mut r).1, None);
    assert!(!r.env.dirs.settings_path().exists());
    // New from a template still works, mapping its patches as any new workspace's.
    let doc = open_new(&mut r, from("Tour"));
    assert_eq!(cue_count(&r, doc), 1);
}

#[test]
fn a_listing_is_capped() {
    let mut r = rig(memos(&[1]));
    fs::create_dir_all(folder(&r)).unwrap();
    for n in 0..205 {
        fs::write(file(&r, &format!("t{n:03}")), "x").unwrap();
    }
    match ok(request(&mut r.s, Request::ListTemplates)) {
        Some(ResultData::Templates(list)) => {
            assert_eq!(list.templates.len(), 200);
            assert!(list.warning.is_some());
        }
        other => panic!("{other:?}"),
    }
}

/// A rig whose templates thread a test can hold: before it does anything (`held`), or once it
/// is changing a file (`inside`).
struct Disk {
    r: Rig,
    held: Gate,
    inside: Gate,
    time: ProbeTime,
    _release: Release,
}

fn disk(ws: Workspace) -> Disk {
    let (held, inside, time) = (Gate::default(), Gate::default(), ProbeTime::new());
    let hooks = (held.hook(), inside.hook(), time.clock());
    let r = rig_tweak(ws, env(), |c| {
        c.template_hook = Some(hooks.0);
        c.template_change_hook = Some(hooks.1);
        c.stall_clock = hooks.2;
    });
    Disk {
        _release: Release(vec![held.clone(), inside.clone()]),
        r,
        held,
        inside,
        time,
    }
}

type Replies = openlab_engine::control::ReplyRx;

/// Sends a request and does not wait for it.
fn post(r: &mut Rig, request: Request) -> Replies {
    let (reply, replies) = openlab_engine::control::reply_channel();
    let id = r.s.request_id();
    let message = ClientMessage::Request { id, request };
    r.s.control_mut()
        .handle(openlab_engine::control::Inbox::Client { message, reply });
    replies
}

fn answer(replies: &mut Replies) -> Outcome {
    result_of(std::iter::from_fn(|| replies.try_recv().ok()).collect())
}

/// Sends `request`, holds it at `gate`, lets the read timeout pass and gives the message of the
/// `io` it is answered with. The thread stays held.
fn time_out(d: &mut Disk, inside: bool, request: Request) -> String {
    let gate = if inside { &d.inside } else { &d.held };
    let gate = gate.clone();
    gate.armed.store(true, Ordering::SeqCst);
    gate.entered.store(false, Ordering::SeqCst);
    let mut replies = post(&mut d.r, request);
    assert!(d.r.s.wait_for(|_| gate.entered.load(Ordering::SeqCst)));
    d.time.advance(Duration::from_secs(21));
    assert!(d.r.s.wait_for(|c| c.docs_busy() == 0));
    // Later requests are not held: only this thread is.
    gate.armed.store(false, Ordering::SeqCst);
    match answer(&mut replies) {
        Outcome::Error(e) => {
            assert_eq!(e.code, ErrorCode::Io);
            e.message
        }
        other => panic!("{other:?}"),
    }
}

/// Lets the held threads run and waits until they have ended.
fn let_go(d: &mut Disk) {
    d.held.release();
    d.inside.release();
    assert!(d.r.s.wait_for(|c| c.stuck_templates() == 0));
}

fn delete(name: &str) -> Request {
    Request::DeleteTemplate { name: name.into() }
}

#[test]
fn a_delete_that_was_answered_removes_nothing_later() {
    let mut d = disk(memos(&[1]));
    put(&d.r, "Tour", &memos(&[5]));
    let message = time_out(&mut d, false, delete("Tour"));
    assert!(message.contains("nothing was changed"), "{message}");
    // No other change starts meanwhile; reading goes on.
    for request_ in [
        delete("Tour"),
        Request::SaveTemplate {
            name: "Tour".into(),
            replace: true,
        },
    ] {
        assert_eq!(code(request(&mut d.r.s, request_)), ErrorCode::Io);
    }
    assert_eq!(names(&mut d.r), ["Tour"]);
    // A newer template of the name, and a workspace opened from its file.
    put(&d.r, "Tour", &memos(&[6, 7]));
    let newer = fs::read(file(&d.r, "Tour")).unwrap();
    let path = file(&d.r, "Tour").to_string_lossy().into_owned();
    opened(request(
        &mut d.r.s,
        Request::Open {
            path,
            recovery: None,
            standby: None,
        },
    ));
    let_go(&mut d);
    assert_eq!(fs::read(file(&d.r, "Tour")).unwrap(), newer);
}

#[test]
fn a_save_that_was_answered_overwrites_nothing_later() {
    for (name, replace) in [("Tour", true), ("Fresh", false)] {
        let mut d = disk(memos(&[1]));
        put(&d.r, "Tour", &memos(&[5]));
        let save = Request::SaveTemplate {
            name: name.into(),
            replace,
        };
        let message = time_out(&mut d, false, save);
        assert!(message.contains("nothing was changed"), "{message}");
        put(&d.r, "Tour", &memos(&[6, 7]));
        let before = files_under(&folder(&d.r));
        let newer = fs::read(file(&d.r, "Tour")).unwrap();
        let_go(&mut d);
        assert_eq!(files_under(&folder(&d.r)), before);
        assert_eq!(fs::read(file(&d.r, "Tour")).unwrap(), newer);
    }
}

#[test]
fn a_volume_that_stalls_inside_a_change_is_not_called_unchanged() {
    let mut d = disk(memos(&[1]));
    put(&d.r, "Tour", &memos(&[5]));
    ok(set_default(&mut d.r, Some("Tour")));
    let message = time_out(&mut d, true, delete("Tour"));
    assert!(message.contains("not known"), "{message}");
    assert_eq!(
        code(request(&mut d.r.s, delete("Tour"))),
        ErrorCode::Io,
        "no change beside the stuck one"
    );
    let_go(&mut d);
    // It happened after all, and the settings follow it.
    assert!(d.r.s.wait_for(|c| c.machine().default_template.is_none()));
    assert!(!file(&d.r, "Tour").exists());
    assert_eq!(listing(&mut d.r), (Vec::new(), None));
}

#[test]
fn a_new_template_replaces_nothing_that_appeared_while_it_was_written() {
    let mut d = disk(memos(&[1]));
    d.inside.armed.store(true, Ordering::SeqCst);
    let mut replies = post(
        &mut d.r,
        Request::SaveTemplate {
            name: "Tour".into(),
            replace: false,
        },
    );
    assert!(d.r.s.wait_for(|_| d.inside.entered.load(Ordering::SeqCst)));
    put(&d.r, "Tour", &memos(&[5]));
    let theirs = fs::read(file(&d.r, "Tour")).unwrap();
    d.inside.release();
    assert!(d.r.s.wait_for(|c| c.docs_busy() == 0));
    assert_eq!(code(answer(&mut replies)), ErrorCode::AlreadyExists);
    assert_eq!(files_under(&folder(&d.r)), [file(&d.r, "Tour")]);
    assert_eq!(fs::read(file(&d.r, "Tour")).unwrap(), theirs);
}

#[test]
fn only_so_many_template_requests_wait() {
    let mut d = disk(memos(&[1]));
    d.held.armed.store(true, Ordering::SeqCst);
    let mut waiting: Vec<Replies> = (0..17)
        .map(|_| post(&mut d.r, Request::ListTemplates))
        .collect();
    let mut over = post(&mut d.r, Request::ListTemplates);
    assert_eq!(code(answer(&mut over)), ErrorCode::CommandRefused);
    d.held.release();
    assert!(d.r.s.wait_for(|c| c.docs_busy() == 0));
    for replies in &mut waiting {
        ok(answer(replies));
    }
}

#[cfg(unix)]
#[test]
fn saving_never_writes_through_a_link() {
    let mut r = rig(memos(&[1]));
    let outside = r.env.show_dir().join("outside.openlab");
    fs::write(&outside, save_show(&memos(&[5])).unwrap()).unwrap();
    let bytes = fs::read(&outside).unwrap();
    fs::create_dir_all(folder(&r)).unwrap();
    std::os::unix::fs::symlink(&outside, file(&r, "Tour")).unwrap();
    assert_eq!(code(save_as_template(&mut r, "Tour", true)), ErrorCode::Io);
    assert_eq!(fs::read(&outside).unwrap(), bytes);
    assert!(file(&r, "Tour").symlink_metadata().unwrap().is_symlink());
}

/// Two spellings of one name, which this file system keeps apart: neither destroys the other.
#[cfg(target_os = "linux")]
#[test]
fn a_rename_never_replaces_another_file_of_the_same_name() {
    let mut r = rig(memos(&[1]));
    let (composed, decomposed) = ("Caf\u{e9}", "Cafe\u{301}");
    put(&r, composed, &memos(&[5]));
    put(&r, decomposed, &memos(&[6, 7]));
    let kept =
        |r: &Rig| [composed, decomposed].map(|name| fs::read(file(r, name)).unwrap_or_default());
    let before = kept(&r);
    let rename = Request::RenameTemplate {
        name: composed.into(),
        new_name: composed.into(),
    };
    assert_eq!(code(request(&mut r.s, rename)), ErrorCode::AlreadyExists);
    assert_eq!(kept(&r), before);
    // A link of the other spelling is not replaced either.
    fs::remove_file(file(&r, composed)).unwrap();
    std::os::unix::fs::symlink("nowhere", file(&r, composed)).unwrap();
    let rename = Request::RenameTemplate {
        name: composed.into(),
        new_name: composed.into(),
    };
    assert_eq!(code(request(&mut r.s, rename)), ErrorCode::AlreadyExists);
    assert!(file(&r, composed).symlink_metadata().unwrap().is_symlink());
    assert_eq!(kept(&r)[1], before[1]);
}

#[test]
fn a_new_workspace_from_a_template_is_in_edit_mode_with_full_paths() {
    let env = env();
    let show = env.show_path();
    let mut stage = openlab_core::Stage::new(
        openlab_core::StageId(uuid::Uuid::from_u128(77)),
        "Stage",
        1920,
        1080,
    );
    stage.mask = Some(MediaRef::new("mask.png"));
    let mut ws = memos(&[1]);
    ws.stages = vec![stage];
    fs::write(&show, save_show(&ws).unwrap()).unwrap();
    let path = show.clone();
    let mask = env.show_dir().join("mask.png");
    let mut r = rig_tweak(ws.clone(), env, |c| c.show_path = Some(path));
    ok(save_as_template(&mut r, "Tour", false));
    let template = load_show(&fs::read_to_string(file(&r, "Tour")).unwrap())
        .unwrap()
        .workspace;
    let saved = template.stages[0].mask.as_ref().unwrap();
    assert_eq!(Path::new(saved.as_str()), mask);

    // A template file somebody saved in Show Mode.
    ws.show_mode = true;
    put(&r, "Show", &ws);
    assert!(
        fs::read_to_string(file(&r, "Show"))
            .unwrap()
            .contains("show_mode")
    );
    let doc = open_new(&mut r, from("Show"));
    assert!(
        !r.s.control()
            .doc(doc)
            .unwrap()
            .snapshot()
            .document
            .show_mode
    );
}

/// Effects of a cue's sound and picture and of a patch, a blend mode, what a Fade holds for an effect
/// and a list's own trigger come with a template; in the new workspace the trigger starts the
/// cue, heard through its effect and the patch's.
#[test]
fn a_template_keeps_effects_blend_modes_and_a_lists_own_trigger() {
    use serde_json::json;
    let key = openlab_core::Hotkey {
        key: "f5".into(),
        modifiers: Default::default(),
    };
    let sound = audio(1, &wav(&dc(48_000, 0.5)), 0);
    let picture = json!([{ "id": id(8), "kind": "invert", "on": false, "params": {} }]);
    let text: CueKind = serde_json::from_value(json!({
        "type": "text", "text": "x", "stage": null, "blend_mode": "multiply",
        "picture_effects": picture,
    }))
    .unwrap();
    let fade: CueKind = with_effects(
        crate::live_levels::master_fade(3, 1, 800, 0.5),
        &[trim(1, -3.0)],
    )
    .kind;
    let mut ws = workspace(vec![
        with_effects(sound, &[trim(1, -12.0)]),
        cue(2, text),
        cue(3, fade),
    ]);
    let triggers = &mut ws.cue_lists[0].settings.triggers;
    (triggers.hotkey, triggers.hotkey_enabled) = (Some(key.clone()), true);
    let chain = json!({ "effects": [trim(7, -1.0)] });
    ws.patches[0].outputs[0].chain = serde_json::from_value(chain).unwrap();
    let mut r = rig(ws.clone());
    ok(save_as_template(&mut r, "Tour", false));
    let doc = open_new(&mut r, from("Tour"));
    let got = r.s.control().doc(doc).unwrap().snapshot().workspace.clone();
    assert_eq!(got.cue_lists, ws.cue_lists);
    assert_eq!(got.patches, ws.patches);

    r.s.settle_media();
    r.s.run(BLOCK * 10);
    let at = r.s.now() as usize;
    r.s.hotkey(&key);
    r.s.run(1000);
    let quieter = 0.5 * openlab_core::db_to_gain(-12.0 - 1.0);
    let one = r.s.channel(0);
    assert_level(
        &one[at + 200..],
        quieter,
        0.002,
        "its effect and the output's",
    );
}

/// Who can hold `Tour.openlab`.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum HeldBy {
    OpenThroughALink,
    SavedThroughALink,
    Saving,
    ClosedSaving,
    Opening,
    TemplateChange,
}

/// Sends a request from the first doc (or `from`) and waits for its result alone: a held
/// worker stays busy meanwhile.
#[cfg(unix)]
fn ask_from(r: &mut Rig, from: Option<DocId>, request: Request) -> Outcome {
    let (reply, replies) = openlab_engine::control::reply_channel();
    let id = r.s.request_id();
    let message = ClientMessage::Request { id, request };
    let message = match from {
        Some(doc) => openlab_engine::control::Inbox::Conn {
            doc: Some(doc),
            message,
            timing: None,
            reply,
        },
        None => openlab_engine::control::Inbox::Client { message, reply },
    };
    r.s.control_mut().handle(message);
    let replies = std::cell::RefCell::new((replies, Vec::new()));
    assert!(r.s.wait_for(|_| {
        let (rx, got) = &mut *replies.borrow_mut();
        got.extend(std::iter::from_fn(|| rx.try_recv().ok()));
        got.iter()
            .any(|m| matches!(m, ServerMessage::Result { .. }))
    }));
    result_of(replies.into_inner().1)
}

#[cfg(unix)]
fn ask(r: &mut Rig, request: Request) -> Outcome {
    ask_from(r, None, request)
}

/// Every request that opens, saves as, creates, replaces, renames or deletes a show file,
/// against every kind of holder of that file. (A plain `save` writes only the file its own
/// workspace holds, which no other holder can then have.)
#[cfg(unix)]
#[test]
fn a_held_file_is_refused_to_every_request_that_would_touch_it() {
    use HeldBy::*;
    for held in [
        OpenThroughALink,
        SavedThroughALink,
        Saving,
        ClosedSaving,
        Opening,
        TemplateChange,
    ] {
        let (writer, reader, templates) = (Gate::default(), Gate::default(), Gate::default());
        let hooks = (writer.hook(), reader.hook(), templates.hook());
        let mut r = rig_tweak(memos(&[1]), env(), |c| {
            c.save_hook = Some(SaveHook(Arc::new(move |_| (hooks.0.0)())));
            c.doc_hook = Some(hooks.1);
            c.template_hook = Some(hooks.2);
        });
        let _release = Release(vec![writer.clone(), reader.clone(), templates.clone()]);
        let mut theirs = memos(&[5]);
        theirs.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(5));
        put(&r, "Tour", &theirs);
        put(&r, "Spare", &memos(&[6]));
        let tour = file(&r, "Tour");
        let path = tour.to_string_lossy().into_owned();
        let link = r.env.show_dir().join("My Show.openlab");
        std::os::unix::fs::symlink(&tour, &link).unwrap();
        let link = link.to_string_lossy().into_owned();
        let open = |path: &str| Request::Open {
            path: path.to_owned(),
            recovery: None,
            standby: None,
        };
        let save_as = |path: &str| Request::SaveAs {
            path: path.to_owned(),
        };

        match held {
            OpenThroughALink => {
                opened(request(&mut r.s, open(&link)));
            }
            SavedThroughALink => {
                let other = opened(request(&mut r.s, Request::New {}));
                ok(ask_from(&mut r, Some(other), save_as(&link)));
            }
            Saving | ClosedSaving => {
                let other = opened(request(&mut r.s, Request::New {}));
                writer.armed.store(true, Ordering::SeqCst);
                let (reply, _unread) = openlab_engine::control::reply_channel();
                let id = r.s.request_id();
                let message = ClientMessage::Request {
                    id,
                    request: save_as(&path),
                };
                r.s.control_mut()
                    .handle(openlab_engine::control::Inbox::Conn {
                        doc: Some(other),
                        message,
                        timing: None,
                        reply,
                    });
                assert!(r.s.wait_for(|_| writer.entered.load(Ordering::SeqCst)));
                if held == ClosedSaving {
                    r.s.control_mut().close_doc(other, true).unwrap();
                }
            }
            Opening => {
                reader.armed.store(true, Ordering::SeqCst);
                post(&mut r, open(&path));
                assert!(r.s.wait_for(|_| reader.entered.load(Ordering::SeqCst)));
            }
            TemplateChange => {
                templates.armed.store(true, Ordering::SeqCst);
                post(&mut r, delete("Tour"));
                assert!(r.s.wait_for(|_| templates.entered.load(Ordering::SeqCst)));
            }
        }
        let bytes = fs::read(&tour).unwrap();

        // Opening and saving as. While another read is under way, none starts.
        let refused = if held == Opening {
            ErrorCode::CommandRefused
        } else {
            ErrorCode::AlreadyOpen
        };
        assert_eq!(code(ask(&mut r, open(&path))), refused, "{held:?} open");
        assert_eq!(
            code(ask(&mut r, save_as(&path))),
            ErrorCode::AlreadyOpen,
            "{held:?} save_as"
        );
        // An autosave of the file opens, but bound to nothing.
        if held != Opening {
            openlab_engine::persist::write_recovery(&r.env.dirs, &theirs, Some(&tour)).unwrap();
            crate::common::set_mtime(&tour, 1000);
            let recover = Request::OpenRecovery {
                workspace_id: theirs.id,
                path_hash: None,
                modified_ms: None,
                standby: None,
            };
            let doc = opened(ask(&mut r, recover));
            let view = r.s.control().doc(doc).unwrap();
            assert_eq!(view.snapshot().document.path, None, "{held:?}");
            assert!(
                view.warnings().iter().any(|w| matches!(w,
                    WireWarning::Notice { code, message, .. }
                        if code == "recovery_untitled" && message.contains(" is "))),
                "{held:?}"
            );
            r.s.control_mut().close_doc(doc, true).unwrap();
        }
        // Templates wait for a change under way rather than meet it.
        if held != TemplateChange {
            let replace = || Request::SaveTemplate {
                name: "Tour".into(),
                replace: true,
            };
            let rename = |name: &str, new_name: &str| Request::RenameTemplate {
                name: name.into(),
                new_name: new_name.into(),
            };
            for change in [replace(), rename("Tour", "Other"), delete("Tour")] {
                let what = format!("{held:?} {change:?}");
                assert_eq!(code(ask(&mut r, change)), ErrorCode::AlreadyOpen, "{what}");
            }
            assert_eq!(fs::read(&tour).unwrap(), bytes, "{held:?}");
            // The file gone from under its holder: nothing new is put in its place.
            fs::remove_file(&tour).unwrap();
            let create = Request::SaveTemplate {
                name: "Tour".into(),
                replace: false,
            };
            for change in [create, rename("Spare", "Tour")] {
                let what = format!("{held:?} {change:?}");
                assert_eq!(code(ask(&mut r, change)), ErrorCode::AlreadyOpen, "{what}");
            }
            assert!(!tour.exists(), "{held:?}");
        } else {
            assert_eq!(fs::read(&tour).unwrap(), bytes);
        }
        writer.release();
        reader.release();
        templates.release();
        assert!(r.s.wait_for(|c| c.docs_busy() == 0), "{held:?}");
    }
}

#[test]
fn a_template_request_that_panics_holds_nothing_up() {
    let once = Arc::new(AtomicBool::new(true));
    let mut r = rig_tweak(memos(&[1]), env(), |c| {
        c.template_change_hook = Some(DocHook(Arc::new(move || {
            assert!(!once.swap(false, Ordering::SeqCst), "a test's panic");
        })));
    });
    put(&r, "Tour", &memos(&[5]));
    assert_eq!(code(request(&mut r.s, delete("Tour"))), ErrorCode::Internal);
    ok(request(&mut r.s, delete("Tour")));
    assert_eq!(r.s.control().stuck_templates(), 0);
}

/// A change stalled on the Templates volume, before and after it has resolved what it
/// changes, holds up nobody working elsewhere. The template is a link to the show worked on:
/// nothing may resolve it for another's request.
#[cfg(unix)]
#[test]
fn a_stalled_templates_folder_holds_up_nobody_else() {
    for inside in [false, true] {
        let (held, change, time) = (Gate::default(), Gate::default(), ProbeTime::new());
        let hooks = (held.hook(), change.hook(), time.clock(), time.clock());
        let mut r = rig_tweak(memos(&[1]), env(), |c| {
            c.template_hook = Some(hooks.0);
            c.template_change_hook = Some(hooks.1);
            c.stall_clock = hooks.2;
            c.autosave_clock = hooks.3;
        });
        let _release = Release(vec![held.clone(), change.clone()]);
        let show = r.env.show_path();
        fs::write(&show, save_show(&memos(&[5])).unwrap()).unwrap();
        fs::create_dir_all(folder(&r)).unwrap();
        std::os::unix::fs::symlink(&show, file(&r, "Tour")).unwrap();
        let gate = if inside { &change } else { &held };
        gate.armed.store(true, Ordering::SeqCst);
        post(&mut r, delete("Tour"));
        assert!(r.s.wait_for(|_| gate.entered.load(Ordering::SeqCst)));

        let path = show.to_string_lossy().into_owned();
        let doc = opened(ask(
            &mut r,
            Request::Open {
                path: path.clone(),
                recovery: None,
                standby: None,
            },
        ));
        ok(ask_from(&mut r, Some(doc), Request::Save));
        ok(ask_from(&mut r, Some(doc), Request::SaveAs { path }));
        let id = r.s.request_id();
        let (reply, _unread) = openlab_engine::control::reply_channel();
        r.s.control_mut()
            .handle(openlab_engine::control::Inbox::Conn {
                doc: Some(doc),
                message: ClientMessage::Command {
                    id,
                    command: Box::new(Command::RenameWorkspace { name: "x".into() }),
                    coalesce: None,
                },
                timing: None,
                reply,
            });
        let autosaves = r.env.dirs.recovery_dir();
        r.s.control_mut().tick();
        time.advance(Duration::from_secs(60));
        assert!(
            r.s.wait_for(|_| !files_under(&autosaves).is_empty()),
            "{inside}"
        );
    }
}

/// A save as through a link to a template and a replace of that template, each asked before
/// the other could know which file it is at: one of the two is refused.
#[cfg(unix)]
#[test]
fn a_save_and_a_template_change_that_cross_do_not_both_go_through() {
    // The save has no key yet (it waits behind another save); the change has none yet (its
    // thread has not run); and the save never gets one.
    for case in ["save first", "change first", "save stuck"] {
        let (writer, held, time) = (Gate::default(), Gate::default(), ProbeTime::new());
        let hooks = (writer.hook(), held.hook(), time.clock());
        let mut r = rig_tweak(memos(&[1]), env(), |c| {
            c.save_hook = Some(SaveHook(Arc::new(move |_| (hooks.0.0)())));
            c.template_hook = Some(hooks.1);
            c.stall_clock = hooks.2;
        });
        let _release = Release(vec![writer.clone(), held.clone()]);
        put(&r, "Tour", &memos(&[5]));
        let before = fs::read(file(&r, "Tour")).unwrap();
        let link = r.env.show_dir().join("Linked.openlab");
        std::os::unix::fs::symlink(file(&r, "Tour"), &link).unwrap();
        let save_as = |path: &Path| Request::SaveAs {
            path: path.to_string_lossy().into_owned(),
        };
        let replace = Request::SaveTemplate {
            name: "Tour".into(),
            replace: true,
        };
        ok(request(&mut r.s, save_as(&r.env.show_path())));

        if case == "change first" {
            held.armed.store(true, Ordering::SeqCst);
            let mut changed = post(&mut r, replace);
            assert!(r.s.wait_for(|_| held.entered.load(Ordering::SeqCst)));
            ok(ask(&mut r, save_as(&link)));
            let saved = fs::read(file(&r, "Tour")).unwrap();
            held.release();
            assert!(r.s.wait_for(|c| c.docs_busy() == 0));
            assert_eq!(code(answer(&mut changed)), ErrorCode::AlreadyOpen);
            assert_eq!(fs::read(file(&r, "Tour")).unwrap(), saved);
            continue;
        }
        writer.armed.store(true, Ordering::SeqCst);
        let _first = post(&mut r, Request::Save);
        assert!(r.s.wait_for(|_| writer.entered.load(Ordering::SeqCst)));
        let mut saved = post(&mut r, save_as(&link));
        let mut changed = post(&mut r, replace);
        // The change has its keys and waits for the save's.
        assert!(r.s.wait_for(|c| c.template_awaits_holders()), "{case}");
        assert!(changed.try_recv().is_err(), "{case}");
        if case == "save stuck" {
            time.advance(Duration::from_secs(21));
            assert!(r.s.wait_for(|c| c.docs_busy_templates() == 0));
            assert_eq!(code(answer(&mut changed)), ErrorCode::CommandRefused);
            assert_eq!(fs::read(file(&r, "Tour")).unwrap(), before);
        } else {
            writer.release();
            assert!(r.s.wait_for(|c| c.docs_busy() == 0));
            ok(answer(&mut saved));
            assert_eq!(code(answer(&mut changed)), ErrorCode::AlreadyOpen);
            assert_ne!(fs::read(file(&r, "Tour")).unwrap(), before);
        }
    }
}

/// An autosave being recovered may bind to a template: a change to it waits and is refused.
#[test]
fn a_template_is_not_replaced_under_a_recovery_that_is_still_reading() {
    let reader = Gate::default();
    let hook = reader.hook();
    let mut r = rig_tweak(memos(&[1]), env(), |c| c.doc_hook = Some(hook));
    let _release = Release(vec![reader.clone()]);
    let mut theirs = memos(&[5]);
    theirs.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(5));
    put(&r, "Tour", &theirs);
    let tour = file(&r, "Tour");
    let bytes = fs::read(&tour).unwrap();
    openlab_engine::persist::write_recovery(&r.env.dirs, &theirs, Some(&tour)).unwrap();
    crate::common::set_mtime(&tour, 1000);

    reader.armed.store(true, Ordering::SeqCst);
    let mut recovered = post(
        &mut r,
        Request::OpenRecovery {
            workspace_id: theirs.id,
            path_hash: None,
            modified_ms: None,
            standby: None,
        },
    );
    assert!(r.s.wait_for(|_| reader.entered.load(Ordering::SeqCst)));
    let mut replaced = post(
        &mut r,
        Request::SaveTemplate {
            name: "Tour".into(),
            replace: true,
        },
    );
    assert!(r.s.wait_for(|c| c.template_awaits_holders()));
    assert!(replaced.try_recv().is_err());
    reader.release();
    assert!(r.s.wait_for(|c| c.docs_busy() == 0));
    assert_eq!(code(answer(&mut replaced)), ErrorCode::AlreadyOpen);
    let doc = opened(answer(&mut recovered));
    let view = r.s.control().doc(doc).unwrap().snapshot();
    assert_eq!(view.document.path.as_deref(), tour.to_str());
    assert_eq!(fs::read(&tour).unwrap(), bytes);
}

/// The recovery file of a doc that was never saved.
fn recovery_file(r: &Rig, doc: DocId) -> PathBuf {
    let id = r.s.control().doc(doc).unwrap().workspace().id;
    r.env.dirs.recovery_path(id, None)
}

fn unsaved(r: &Rig, doc: DocId) -> bool {
    r.s.control().doc(doc).unwrap().is_unsaved()
}

/// What the app needs after an engine that crashed: the cues of an untouched workspace made from
/// a template are on disk at once, whatever happens to the template, and it is still not unsaved.
#[test]
fn an_untouched_workspace_from_a_template_is_on_disk_at_once_and_closes_without_a_trace() {
    let mut r = rig(memos(&[1]));
    put(&r, "Tour", &memos(&[5, 6]));
    ok(set_default(&mut r, Some("Tour")));

    let blank = opened(request(&mut r.s, Request::NewFromTemplate { name: None }));
    let named = opened(request(&mut r.s, from("Tour")));
    let default = opened(request(&mut r.s, Request::New {}));
    r.s.tick();
    r.s.settle_docs();

    assert!(
        !recovery_file(&r, blank).exists(),
        "a blank one holds nothing"
    );
    let files = [recovery_file(&r, named), recovery_file(&r, default)];
    assert_ne!(files[0], files[1], "each window has its own");
    for (doc, file) in [named, default].into_iter().zip(&files) {
        let kept = load_show(&fs::read_to_string(file).unwrap()).unwrap();
        assert_eq!(kept.workspace.cues().count(), 2);
        assert!(!unsaved(&r, doc));
    }

    // The apps are told which windows are not blank.
    let list = r.s.take_outbound().into_iter().rev().find_map(|m| match m {
        ServerMessage::Workspaces { workspaces } => Some(workspaces),
        _ => None,
    });
    let copies: Vec<DocId> = list
        .unwrap()
        .iter()
        .filter(|w| w.from_template)
        .map(|w| w.doc)
        .collect();
    assert_eq!(copies, [named, default]);

    // Nothing to ask, and nothing left to offer.
    r.s.close_doc(named, false).unwrap();
    r.s.settle_docs();
    crate::show::spin::spin_until("the file to go", || !files[0].exists());
    assert!(files[1].exists(), "the other window's stays");

    let show = r.env.show_dir().join("kept.openlab");
    let id = r.s.request_id();
    let replies = r.s.send_doc(
        default,
        ClientMessage::Request {
            id,
            request: Request::SaveAs {
                path: show.to_str().unwrap().into(),
            },
        },
    );
    ok(result_of(replies));
    r.s.settle_docs();
    assert!(!files[1].exists(), "its show file holds it now");
    r.s.tick();
    let list = r.s.take_outbound().into_iter().rev().find_map(|m| match m {
        ServerMessage::Workspaces { workspaces } => Some(workspaces),
        _ => None,
    });
    assert!(list.unwrap().iter().all(|w| !w.from_template));
}

/// A quit the app asked for leaves no recovery file of an untouched workspace; an engine told to
/// stop by a signal keeps it, for the app that is still there.
#[test]
fn a_quit_removes_an_untouched_copys_recovery_file_and_a_signal_keeps_it() {
    for quit in [true, false] {
        let mut r = rig(memos(&[1]));
        put(&r, "Tour", &memos(&[5]));
        let doc = opened(request(&mut r.s, from("Tour")));
        let file = recovery_file(&r, doc);
        r.s.tick();
        r.s.settle_docs();
        assert!(file.exists());
        let flow = if quit {
            let (tx, _rx) = reply_channel();
            r.s.deliver(Inbox::Conn {
                doc: None,
                message: ClientMessage::Goodbye { shutdown: true },
                timing: None,
                reply: tx,
            })
        } else {
            r.s.deliver(Inbox::Shutdown)
        };
        assert_eq!(flow, Flow::Shutdown);
        let writes = r.s.shutdown();
        assert_eq!((writes.failed, writes.unfinished), (0, 0));
        // Dropping the writer waits for what it was given.
        drop(r.s);
        assert_eq!(file.exists(), !quit, "quit: {quit}");
    }
}

/// The disk refuses the recovery file: the workspace opens and works, the failure is logged once,
/// and the write is tried again at the autosave interval, not every tick.
#[test]
fn a_copy_that_cannot_be_kept_is_logged_once_and_tried_again() {
    let time = ProbeTime::new();
    let clock = time.clock();
    let mut r = rig_tweak(memos(&[1]), env(), move |c| c.autosave_clock = clock);
    put(&r, "Tour", &memos(&[5]));
    let dir = r.env.dirs.recovery_dir();
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    fs::write(&dir, "in the way").unwrap();

    let doc = opened(request(&mut r.s, from("Tour")));
    let file = recovery_file(&r, doc);
    for _ in 0..5 {
        r.s.tick();
        r.s.settle_docs();
    }
    let failures = |r: &mut Rig| {
        r.s.take_outbound()
            .iter()
            .filter(|m| matches!(m, ServerMessage::Log { message, .. } if message.contains("autosave failed")))
            .count()
    };
    assert_eq!(cue_count(&r, doc), 1);
    assert_eq!(failures(&mut r), 1);

    fs::remove_file(&dir).unwrap();
    r.s.tick();
    r.s.settle_docs();
    assert!(!file.exists(), "not every tick");
    time.advance(Duration::from_secs(30));
    r.s.tick();
    r.s.settle_docs();
    assert!(file.exists());
    assert!(!unsaved(&r, doc));
    assert_eq!(failures(&mut r), 0);
}
