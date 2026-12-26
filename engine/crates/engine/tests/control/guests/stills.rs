// SPDX-License-Identifier: GPL-3.0-or-later

//! The pictures of Video cues' files that guests ask for (`cue_still`): what is made, for whom
//! and at what pace. The stage host's part is played by [`Studio`].

use std::collections::BTreeMap;

use openlab_audio::MediaError;
use openlab_core::first_frame::FirstFrame;
use openlab_core::video_probe::{ProbeReport, StillFormat, VideoCodec};
use openlab_core::{StillParts, StillTaken};
use openlab_engine::control::still_reader::StillMaker;
use openlab_engine::control::watch::{FakeFs, WatchConfig, WatchMode};
use openlab_engine::control::{DocSource, ManualClock};

use super::*;

/// Plays `openlab-stage --frame`: each file's picture is one plain colour, its first byte.
#[derive(Clone, Default)]
struct Studio(Arc<Mutex<StudioState>>);

#[derive(Default)]
struct StudioState {
    /// The files read, in order, by their names.
    made: Vec<String>,
    /// Those held up until they are let go.
    held: BTreeMap<String, crossbeam_channel::Receiver<()>>,
    /// Read at this moment, and the most there ever were.
    at_once: (usize, usize),
    ended_early: usize,
}

impl Studio {
    fn maker(&self) -> StillMaker {
        let studio = self.clone();
        StillMaker::new(move |path, _, over| {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            let held = {
                let mut state = studio.0.lock().unwrap();
                state.made.push(name.clone());
                state.at_once.0 += 1;
                state.at_once.1 = state.at_once.1.max(state.at_once.0);
                state.held.get(&name).cloned()
            };
            let mut given_up = false;
            if let Some(held) = held {
                crossbeam_channel::select! {
                    recv(held) -> _ => {}
                    recv(over) -> _ => given_up = true,
                }
            }
            let byte = std::fs::read(path).ok().and_then(|b| b.first().copied());
            let mut state = studio.0.lock().unwrap();
            state.at_once.0 -= 1;
            state.ended_early += usize::from(given_up);
            match byte {
                _ if given_up => Err("nobody waits".into()),
                Some(b'?') => Ok(None),
                Some(byte) => Ok(FirstFrame::new(320, 180, vec![byte; 320 * 180 * 4])),
                None => Err("gone".into()),
            }
        })
    }

    /// Holds up `name` until what is given back is dropped.
    fn hold(&self, name: &str) -> crossbeam_channel::Sender<()> {
        let (gate, held) = crossbeam_channel::bounded(0);
        self.0.lock().unwrap().held.insert(name.into(), held);
        gate
    }

    fn made(&self) -> Vec<String> {
        self.0.lock().unwrap().made.clone()
    }
}

/// While one is there for its name, the probe of a file waits for the other end to go.
static SLOW: Mutex<BTreeMap<&str, crossbeam_channel::Receiver<()>>> = Mutex::new(BTreeMap::new());

/// Holds up the probes of files called `name`, one test's own, until what is given back is dropped.
fn slow_probe(name: &'static str) -> crossbeam_channel::Sender<()> {
    let (gate, held) = crossbeam_channel::bounded(0);
    SLOW.lock().unwrap().insert(name, held);
    gate
}

/// What the stage host's probe would say, by the file's name.
fn probe(path: &Path) -> Result<ProbeReport, MediaError> {
    let name = path.file_name().unwrap().to_str().unwrap();
    let video = |codec, side| ProbeReport::Video {
        codec,
        width: side,
        height: side,
        fps: 25.0,
        duration: 2.0,
    };
    let slow = SLOW.lock().unwrap().get(name).cloned();
    let _ = slow.map(|slow| slow.recv());
    // `away.png` is on a disk only the media watch looks at.
    if !path.is_file() && name != "away.png" {
        return Err(MediaError::NotFound(path.to_path_buf()));
    }
    Ok(match name {
        "hap.mov" => video(VideoCodec::Hap, 64),
        "huge.mov" => video(VideoCodec::H264, 4097),
        name if name.ends_with(".mov") => video(VideoCodec::H264, 4096),
        _ => ProbeReport::Still {
            format: StillFormat::Png,
            width: 640,
            height: 360,
        },
    })
}

fn video(n: u128, path: Option<&Path>) -> Cue {
    let kind = CueKind::Video {
        media: path.map(|p| MediaRef::new(p.to_str().unwrap())),
        stage: None,
        duration: None,
        geometry: Default::default(),
        timing: Default::default(),
        sound: Default::default(),
        picture: Default::default(),
    };
    cue(n, kind)
}

struct Pictures {
    r: Rig,
    studio: Studio,
    /// The files, outside the show folder.
    files: tempfile::TempDir,
}

/// Video cues 1, 2 and so on with these files, each holding its own name; `-` is a cue with none,
/// and `blank.png` holds what gives no picture. The last cue is a Memo.
fn pictures(names: &[&str]) -> Pictures {
    let files = tempfile::tempdir().unwrap();
    let mut cues: Vec<Cue> = (1..)
        .zip(names)
        .map(|(n, name)| {
            let path = files.path().join(name);
            if *name != "gone.png" && *name != "-" {
                let held = if *name == "blank.png" { "?" } else { name };
                std::fs::write(&path, held).unwrap();
            }
            video(n, (*name != "-").then_some(path.as_path()))
        })
        .collect();
    cues.push(cue(names.len() as u128 + 1, CueKind::Memo));
    let studio = Studio::default();
    let maker = studio.maker();
    let mut r = rig_with(
        cues,
        |c| c,
        |c| {
            c.still = Some(maker);
            c.picture_probe = Some(probe);
            c.watch.mode = WatchMode::Manual;
        },
    );
    r.s.settle_media();
    Pictures { r, studio, files }
}

fn piece(n: u128, have: Option<String>, from: u32) -> impl Fn(RequestId) -> ClientMessage {
    let request = Request::CueStill {
        cue: id(n),
        have,
        from,
    };
    move |id| ClientMessage::Request {
        id,
        request: request.clone(),
    }
}

/// What the guest was answered by now, each with its id.
fn answers(guest: &mut Guest) -> Vec<(u64, Outcome)> {
    let outputs = guest.outputs().into_iter();
    outputs
        .filter_map(|o| match o {
            GuestOutput::Message(m) => match *m {
                ServerMessage::Result { id, outcome } => Some((id.0, outcome)),
                _ => None,
            },
            GuestOutput::Notice(_) => None,
        })
        .collect()
}

impl Pictures {
    /// One request, answered: the clock goes on by a second whenever it has to wait, as one
    /// making is started a second.
    fn piece(&mut self, guest: &mut Guest, make: impl Fn(RequestId) -> ClientMessage) -> Outcome {
        let id = guest.id();
        guest.line.send(make(id), None).unwrap();
        for _ in 0..5000 {
            self.r.s.tick();
            if let Some(answer) = guest.answer_to(id) {
                return answer;
            }
            self.r.wait(20);
            self.r.s.wait_step();
        }
        panic!("no answer");
    }

    /// The whole picture of cue `n`, as an app puts it together: its name and its colour.
    fn whole(
        &mut self,
        guest: &mut Guest,
        n: u128,
        have: Option<String>,
    ) -> Result<Option<(String, u8)>, ErrorCode> {
        let mut parts = StillParts::new(have);
        loop {
            let request = parts.request(id(n));
            let make = |id| ClientMessage::Request {
                id,
                request: request.clone(),
            };
            let answer = match self.piece(guest, make) {
                Outcome::Ok(ok) => ok.data,
                Outcome::Error(e) => {
                    let text = e.message;
                    assert!(!text.contains(['/', '\\']), "no path: {text}");
                    return Err(e.code);
                }
            };
            let Some(ResultData::CueStill(piece)) = answer else {
                panic!("{answer:?}");
            };
            match parts.take(&piece) {
                StillTaken::More => {}
                StillTaken::Same => return Ok(None),
                StillTaken::Whole(id, frame) => {
                    assert_eq!(frame.size(), (320, 180));
                    let colour = *frame.rgba().first().unwrap();
                    assert!(frame.rgba().iter().all(|b| *b == colour), "mixed");
                    return Ok(Some((id, colour)));
                }
                StillTaken::Nothing => panic!("{piece:?}"),
            }
        }
    }

    fn view(&mut self, n: u8) -> Guest {
        self.r.join(n, openlab_core::NEW_GUEST_RIGHTS)
    }

    /// The loop's turns, and those of the thread that makes pictures, until `done`.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..5000 {
            self.r.s.tick();
            if done(self) {
                return;
            }
            self.r.s.wait_step();
        }
        panic!("never: {what}");
    }
}

#[test]
fn a_picture_is_made_once_sent_with_view_alone_and_not_again_while_it_is_the_same() {
    let mut p = pictures(&["a.png", "b.mov"]);
    let (mut one, mut two) = (p.view(1), p.view(2));
    let (still, colour) = p.whole(&mut one, 1, None).unwrap().unwrap();
    assert_eq!(colour, b'a');
    assert_eq!(p.whole(&mut one, 1, Some(still.clone())), Ok(None));
    assert_eq!(p.whole(&mut two, 1, None), Ok(Some((still.clone(), b'a'))));
    assert_eq!(p.whole(&mut two, 2, Some(still)).unwrap().unwrap().1, b'b');
    assert_eq!(p.studio.made(), ["a.png", "b.mov"]);

    // The show computer's own app reads the file itself.
    let id = p.r.s.request_id();
    let own = p.r.s.send(piece(1, None, 0)(id));
    assert_eq!(code(outcome(own.last())), Err(ErrorCode::Unsupported));
}

#[test]
fn what_has_no_picture_is_refused_and_no_process_starts() {
    let mut p = pictures(&["-", "gone.png", "hap.mov", "huge.mov"]);
    let mut g = p.view(1);
    for n in 1..=5 {
        assert_eq!(p.whole(&mut g, n, None), Err(ErrorCode::Unsupported), "{n}");
    }
    assert_eq!(p.whole(&mut g, 99, None), Err(ErrorCode::NotFound));
    assert!(p.studio.made().is_empty());
    // One that turns out to give none is known then.
    let mut p = pictures(&["blank.png"]);
    let mut g = p.view(1);
    for _ in 0..3 {
        assert_eq!(p.whole(&mut g, 1, None), Err(ErrorCode::Unsupported));
    }
    assert_eq!(p.studio.made(), ["blank.png"]);
}

/// Another file under the same name is another picture, also in the middle of being sent, and
/// one that is gone has none until it is back.
#[test]
fn a_file_replaced_under_its_name_gives_its_new_picture() {
    let mut p = pictures(&["a.png"]);
    let path = p.files.path().join("a.png");
    let mut g = p.view(1);
    let (still, _) = p.whole(&mut g, 1, None).unwrap().unwrap();
    let watched = |p: &mut Pictures| {
        // One look finds it changed, the next that it is whole.
        for _ in 0..3 {
            p.r.s.watch_pass();
        }
        p.r.s.settle_media();
    };
    std::fs::write(&path, "z, another picture").unwrap();
    watched(&mut p);
    let (new, colour) = p.whole(&mut g, 1, Some(still.clone())).unwrap().unwrap();
    assert!(new != still && colour == b'z');

    std::fs::remove_file(&path).unwrap();
    watched(&mut p);
    let gone = p.whole(&mut g, 1, Some(new.clone()));
    assert_eq!(gone, Err(ErrorCode::Unsupported));
    assert_eq!(
        p.studio.made().len(),
        2,
        "no process for a file that is not there"
    );
    std::fs::write(&path, "z, another picture").unwrap();
    watched(&mut p);
    assert_eq!(
        p.whole(&mut g, 1, Some(new)),
        Ok(None),
        "the picture it had"
    );

    // Changed after its first piece was sent: what follows says it is of another.
    let first = p.piece(&mut g, piece(1, None, 0));
    std::fs::write(&path, "y, and one more").unwrap();
    watched(&mut p);
    let next = p.piece(&mut g, piece(1, None, 12_000));
    let of = |outcome| match outcome {
        Outcome::Ok(OkBody {
            data: Some(ResultData::CueStill(piece)),
            ..
        }) => piece.still,
        other => panic!("{other:?}"),
    };
    assert_ne!(of(first), of(next));
}

#[test]
fn show_mode_sends_what_there_is_and_makes_nothing() {
    let mut p = pictures(&["a.png", "b.png"]);
    let mut g = p.view(1);
    let (still, _) = p.whole(&mut g, 1, None).unwrap().unwrap();
    // One being made as it is switched on is given up.
    let gate = p.studio.hold("b.png");
    p.r.wait(1000);
    assert!(g.send(piece(2, None, 0), None));
    p.until("it is being made", |p| p.studio.made().len() == 2);
    p.r.host(Request::SetShowMode { on: true });
    p.r.wait(20);
    let mut told = Vec::new();
    p.until("it is given up", |p| {
        told.extend(g.results());
        p.studio.0.lock().unwrap().ended_early == 1
    });
    assert_eq!(told, [Err(ErrorCode::ShowModeViewOnly)]);
    drop(gate);
    p.r.wait(5000);
    assert_eq!(p.whole(&mut g, 2, None), Err(ErrorCode::ShowModeViewOnly));
    assert_eq!(p.whole(&mut g, 1, None).unwrap().unwrap().0, still);
    assert_eq!(p.studio.made().len(), 2, "no process");
    p.r.host(Request::SetShowMode { on: false });
    assert_eq!(p.whole(&mut g, 2, None).unwrap().unwrap().1, b'b');
}

/// The process would run beside whichever show it is. The guest is not told of the other show: its
/// request waits.
#[test]
fn show_mode_of_another_show_makes_nothing_either_until_it_ends() {
    let mut p = pictures(&["a.png", "b.png"]);
    let mut g = p.view(1);
    let (still, _) = p.whole(&mut g, 1, None).unwrap().unwrap();
    let mut other = workspace(vec![cue(1, CueKind::Memo)]);
    other.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(77));
    let other = (p.r.s.open_doc(DocSource::Workspace(Box::new(other)))).unwrap();
    p.r.s.settle_media();
    let show_mode = |p: &mut Pictures, on| {
        let id = p.r.s.request_id();
        let request = Request::SetShowMode { on };
        let told =
            p.r.s
                .send_doc(other, ClientMessage::Request { id, request });
        assert_eq!(code(outcome(told.last())), Ok(()));
    };
    // One being made as it is switched on is given up.
    let gate = p.studio.hold("b.png");
    p.r.wait(1000);
    assert!(g.send(piece(2, None, 0), None));
    p.until("it is being made", |p| p.studio.made().len() == 2);
    show_mode(&mut p, true);
    p.until("it is given up", |p| {
        p.r.wait(20);
        p.studio.0.lock().unwrap().ended_early == 1
    });
    drop(gate);
    for _ in 0..100 {
        p.r.wait(1000);
        p.r.s.tick();
        p.r.s.wait_step();
    }
    assert!(answers(&mut g).is_empty(), "it waits");
    assert_eq!(p.studio.made().len(), 2, "no process");
    let mut two = p.view(2);
    assert_eq!(p.whole(&mut two, 1, None).unwrap().unwrap().0, still);
    show_mode(&mut p, false);
    p.until("it is made", |p| {
        p.r.wait(20);
        matches!(&answers(&mut g)[..], [(_, Outcome::Ok(_))])
    });
    assert_eq!(p.studio.made(), ["a.png", "b.png", "b.png"]);
}

#[test]
fn a_right_taken_away_counts_for_the_next_piece() {
    let mut p = pictures(&["a.png"]);
    let mut g = p.view(1);
    assert!(matches!(p.piece(&mut g, piece(1, None, 0)), Outcome::Ok(_)));
    // Its place goes with View, as a request is on its way: it is never answered with pixels.
    assert!(g.send(piece(1, None, 12_000), None));
    let (key, rights) = (key(1), CollabRights::NONE);
    p.r.host(Request::SetGuestRights {
        key,
        rights: rights.into(),
    });
    p.r.wait(100);
    p.r.s.tick();
    assert!(
        answers(&mut g)
            .iter()
            .all(|(_, o)| matches!(o, Outcome::Error(_)))
    );
}

/// A second request calls off the first, a third is refused; one file is read at a time and one
/// started a second, for all guests together; what nobody waits for any more is ended.
#[test]
fn stepping_through_cues_reads_one_file_at_a_time_and_only_what_is_waited_for() {
    let mut p = pictures(&["a.png", "b.png", "c.png"]);
    let (mut one, mut two) = (p.view(1), p.view(2));
    let gates = ["a.png", "b.png"].map(|name| p.studio.hold(name));
    assert!(one.send(piece(1, None, 0), None));
    p.until("a is being read", |p| p.studio.made() == ["a.png"]);
    // Neither answer is taken yet, so a third is one too many.
    assert!(one.send(piece(2, None, 0), None));
    assert!(!one.send(piece(3, None, 0), None));
    p.until("a is ended", |p| {
        p.studio.0.lock().unwrap().ended_early == 1
    });
    let first = answers(&mut one);
    assert!(matches!(&first[..], [(1, Outcome::Error(e))] if e.code == ErrorCode::Cancelled));
    // The next starts a second after it, however soon it ended.
    for _ in 0..20 {
        p.r.s.tick();
    }
    assert_eq!(p.studio.made(), ["a.png"]);
    p.r.wait(1000);
    p.until("b is being read", |p| p.studio.made().len() == 2);
    // Two wait for one reading; it goes on while either does.
    assert!(two.send(piece(2, None, 0), None));
    p.r.wait(5000);
    p.r.s.tick();
    drop(one);
    for _ in 0..20 {
        p.r.s.tick();
    }
    drop(gates);
    p.until("b is there", |p| {
        p.r.wait(20);
        matches!(&answers(&mut two)[..], [(1, Outcome::Ok(_))])
    });
    let state = p.studio.0.lock().unwrap();
    assert_eq!((state.at_once.1, state.ended_early), (1, 1));
    assert_eq!(state.made, ["a.png", "b.png"]);
}

/// A guest that asks for another picture before the last is made, on and on, keeps nobody else's
/// waiting.
#[test]
fn a_guest_that_changes_its_mind_without_end_keeps_no_other_waiting() {
    let mut p = pictures(&["a.png", "b.png", "c.png"]);
    let (mut one, mut two) = (p.view(1), p.view(2));
    let _gates = ["a.png", "b.png"].map(|name| p.studio.hold(name));
    assert!(one.send(piece(1, None, 0), None));
    p.until("a is being read", |p| p.studio.made() == ["a.png"]);
    assert!(two.send(piece(3, None, 0), None));
    let mut told = Vec::new();
    for turn in 0..6 {
        assert!(one.send(piece(1 + (turn + 1) % 2, None, 0), None));
        p.until("the one before is ended", |p| {
            answers(&mut one);
            p.studio.0.lock().unwrap().at_once.0 == 0
        });
        p.r.wait(1000);
        for _ in 0..20 {
            p.r.s.tick();
            p.r.s.wait_step();
        }
        told.extend(answers(&mut two));
    }
    assert!(matches!(&told[..], [(1, Outcome::Ok(_))]), "{told:?}");
}

/// All guests together get one piece in 20 ms, in turn, and a person's edits go on at their own
/// pace beside them.
#[test]
fn pieces_have_a_pace_of_their_own_and_take_nothing_from_edits() {
    let mut p = pictures(&["a.png"]);
    let mut guests: Vec<Guest> = (1..=3).map(|n| p.r.join(n, EDIT)).collect();
    p.whole(&mut guests[0], 1, None).unwrap();
    p.r.wait(1000);
    p.r.s.tick();
    let mut got = [0; 3];
    let (mut edits, mut most) = (0, 0);
    for g in &mut guests {
        assert!(g.send(piece(1, None, 0), None));
    }
    for turn in 0..90 {
        let g = &mut guests[0];
        g.send(|id| edit(id, rename(2, &format!("n{turn}"))), None);
        p.r.s.tick();
        let mut now = 0;
        for (g, got) in guests.iter_mut().zip(&mut got) {
            for (_, outcome) in answers(g) {
                match outcome {
                    Outcome::Ok(OkBody {
                        data: Some(ResultData::CueStill(_)),
                        ..
                    }) => {
                        now += 1;
                        *got += 1;
                        assert!(g.send(piece(1, None, 0), None));
                    }
                    outcome => {
                        assert_eq!(code(outcome), Ok(()));
                        edits += 1;
                    }
                }
            }
        }
        most = most.max(now);
        // Nothing more before the time is up.
        p.r.s.tick();
        assert!(guests[1..].iter_mut().all(|g| answers(g).is_empty()));
        p.r.wait(20);
    }
    assert_eq!((got, most), ([30, 30, 30], 1));
    assert!(edits >= 85, "{edits} edits in 90 turns");
}

/// A piece asked for after an edit is of the file that edit set, also when the edit has to wait
/// for its turn and the piece would not.
#[test]
fn a_picture_waits_for_the_edits_sent_before_it() {
    let mut p = pictures(&["a.png", "b.png"]);
    let mut g = p.r.join(1, EDIT);
    p.whole(&mut g, 1, None).unwrap();
    p.r.wait(1000);
    // The pace of edits is used up.
    assert!(g.send(|id| edit(id, rename(2, "n")), None));
    p.r.s.tick();
    assert_eq!(g.results(), [Ok(())]);
    let remove = CueProperty::Media { value: None };
    assert!(g.send(|id| edit(id, set(1, remove)), None));
    assert!(g.send(piece(1, None, 0), None));
    for _ in 0..3 {
        p.r.s.tick();
        assert_eq!(g.results(), []);
    }
    let mut told = Vec::new();
    p.until("both answers", |p| {
        p.r.wait(20);
        told.extend(g.results());
        told.len() == 2
    });
    assert_eq!(told, [Ok(()), Err(ErrorCode::Unsupported)]);
}

/// While a file that took another's place is being read, nobody is told that the old picture is
/// still the cue's.
#[test]
fn a_picture_waits_until_a_changed_file_is_read() {
    let mut p = pictures(&["slow.png"]);
    let mut g = p.view(1);
    let (still, _) = p.whole(&mut g, 1, None).unwrap().unwrap();
    let gate = slow_probe("slow.png");
    std::fs::write(p.files.path().join("slow.png"), "z, another picture").unwrap();
    for _ in 0..3 {
        p.r.s.watch_pass();
    }
    assert!(g.send(piece(1, Some(still.clone()), 0), None));
    for _ in 0..20 {
        p.r.wait(20);
        p.r.s.tick();
    }
    assert!(answers(&mut g).is_empty(), "it is not known yet");
    drop(gate);
    let mut told = Vec::new();
    p.until("the new one", |p| {
        p.r.wait(20);
        told.extend(answers(&mut g));
        !told.is_empty()
    });
    let [
        (
            _,
            Outcome::Ok(OkBody {
                data: Some(ResultData::CueStill(new)),
                ..
            }),
        ),
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    assert!(new.still != still && !new.pixels.is_empty());
}

/// A cue's file is cleared and put back by an undo: until it was read again the show computer does
/// not know what it is, and the guest that asks at once waits for its picture. A file that then
/// turns out to have none is refused.
#[test]
fn a_picture_waits_for_a_file_put_back_by_an_undo() {
    let mut p = pictures(&["back.png", "hap.mov"]);
    let mut g = p.view(1);
    let (still, _) = p.whole(&mut g, 1, None).unwrap().unwrap();
    let again = |p: &mut Pictures, g: &mut Guest, n, name| {
        let gate = slow_probe(name);
        p.r.host_edit(set(n, CueProperty::Media { value: None }));
        p.r.s.tick();
        p.r.host_undo();
        assert!(g.send(piece(n, None, 0), None));
        for _ in 0..20 {
            p.r.wait(20);
            p.r.s.tick();
        }
        assert!(answers(g).is_empty(), "it is not known yet");
        drop(gate);
        let mut told = Vec::new();
        p.until("the answer", |p| {
            p.r.wait(20);
            told.extend(answers(g));
            !told.is_empty()
        });
        told.remove(0).1
    };
    match again(&mut p, &mut g, 1, "back.png") {
        Outcome::Ok(OkBody {
            data: Some(ResultData::CueStill(piece)),
            ..
        }) => assert_eq!(piece.still, still),
        other => panic!("{other:?}"),
    }
    let none = again(&mut p, &mut g, 2, "hap.mov");
    assert_eq!(code(none), Err(ErrorCode::Unsupported));
}

/// A file on a disk the media watch found not answering is not tried.
#[test]
fn no_process_starts_for_a_file_on_a_stalled_disk() {
    let away = Path::new("/Volumes/Away/away.png");
    let (fs, clock) = (FakeFs::new(), ManualClock::new(1_000_000));
    fs.put(away, 2);
    let mut p = pictures(&[]);
    let maker = p.studio.maker();
    p.r = rig_with(
        vec![video(1, Some(away))],
        |c| c,
        |c| {
            c.still = Some(maker);
            c.picture_probe = Some(probe);
            c.clock = clock.clock();
            c.watch = WatchConfig {
                fs: Arc::new(fs.clone()),
                period: Duration::from_millis(1),
                mode: WatchMode::Thread,
                clock: clock.clock(),
                ..WatchConfig::default()
            };
        },
    );
    p.r.s.settle_media();
    let mut g = p.view(1);
    let hang = fs.hang(away);
    assert!(fs.wait_hanging(away, Duration::from_secs(30)));
    p.r.s.tick();
    clock.advance(10_000);
    p.r.s.tick();
    assert_eq!(p.r.s.control().abandoned_watchers(), 1);
    assert_eq!(p.whole(&mut g, 1, None), Err(ErrorCode::Io));
    assert!(p.studio.made().is_empty(), "no process");
    hang.release();
}

/// A read that failed for a moment looks like a file that gives none: it is tried again, less and
/// less often.
#[test]
fn a_file_that_gave_no_picture_is_tried_again_later() {
    let mut p = pictures(&["blank.png"]);
    let mut g = p.view(1);
    let none = Err(ErrorCode::Unsupported);
    assert_eq!(p.whole(&mut g, 1, None), none);
    for (after, made) in [(29_000, 1), (1000, 2), (59_000, 2), (1000, 3)] {
        p.r.wait(after);
        assert_eq!(p.whole(&mut g, 1, None), none);
        assert_eq!(p.studio.made().len(), made);
    }
    // The same file to the catalog, readable now.
    std::fs::write(p.files.path().join("blank.png"), "a").unwrap();
    p.r.wait(120_000);
    assert_eq!(p.whole(&mut g, 1, None).unwrap().unwrap().1, b'a');
}

/// A decoder that never ends costs its 20 s once, and then again less and less often: asked in
/// between, no process starts.
#[test]
fn a_file_whose_reading_hangs_is_left_alone_for_a_while() {
    let mut p = pictures(&["a.png"]);
    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&started);
    // As the stage host's runner does: it ends once the 20 s are over, here when it is told.
    let (time_is_up, hangs) = crossbeam_channel::bounded::<()>(1);
    let maker = StillMaker::new(move |_, _, _| {
        if count.fetch_add(1, Ordering::AcqRel) < 3 {
            let _ = hangs.recv();
            return Err("it could not be read in time".into());
        }
        Ok(FirstFrame::new(320, 180, vec![7; 320 * 180 * 4]))
    });
    let path = p.files.path().join("a.png");
    p.r = rig_with(
        vec![video(1, Some(&path))],
        |c| c,
        |c| {
            c.still = Some(maker);
            c.picture_probe = Some(probe);
        },
    );
    p.r.s.settle_media();
    let mut g = p.view(1);
    for (tried, pause) in [(1, 30_000), (2, 60_000), (3, 120_000)] {
        let asked = g.id();
        g.line.send(piece(1, None, 0)(asked), None).unwrap();
        p.until("it is being read", |_| {
            started.load(Ordering::Acquire) == tried
        });
        p.r.wait(20_000);
        time_is_up.send(()).unwrap();
        let mut answer = None;
        p.until("it is given up", |_| {
            answer = answer.take().or_else(|| g.answer_to(asked));
            answer.is_some()
        });
        assert_eq!(code(answer.unwrap()), Err(ErrorCode::Io));
        p.r.wait(pause - 1000);
        assert_eq!(p.whole(&mut g, 1, None), Err(ErrorCode::Io), "at once");
        assert_eq!(started.load(Ordering::Acquire), tried, "no process");
        p.r.wait(1000);
    }
    assert_eq!(p.whole(&mut g, 1, None).unwrap().unwrap().1, 7);
}

/// One file whose reader stays stuck, asked for again and again: no other reader is started for it,
/// and every other file still gives its picture. Once the reader comes back the file is tried again.
#[test]
fn a_stuck_file_is_not_tried_again_and_takes_no_other_files_place() {
    let mut p = pictures(&["a.png", "b.png"]);
    let (stuck, held) = crossbeam_channel::bounded::<()>(0);
    let tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&tries);
    // Deaf to being given up, as a thread stuck in the system is.
    let maker = StillMaker::new(move |path, _, _| {
        if path.ends_with("a.png") {
            count.fetch_add(1, Ordering::AcqRel);
            let _ = held.recv();
        }
        Ok(FirstFrame::new(320, 180, vec![7; 320 * 180 * 4]))
    });
    let files = ["a.png", "b.png"].map(|name| p.files.path().join(name));
    let cues = (1..).zip(&files).map(|(n, path)| video(n, Some(path)));
    p.r = rig_with(
        cues.collect(),
        |c| c,
        |c| {
            c.still = Some(maker);
            c.picture_probe = Some(probe);
        },
    );
    p.r.s.settle_media();
    let mut g = p.view(1);
    let asked = g.id();
    g.line.send(piece(1, None, 0)(asked), None).unwrap();
    p.until("it is being read", |_| tries.load(Ordering::Acquire) == 1);
    p.r.wait(22_000);
    let mut answer = None;
    p.until("it is given up", |_| {
        answer = answer.take().or_else(|| g.answer_to(asked));
        answer.is_some()
    });
    assert_eq!(code(answer.unwrap()), Err(ErrorCode::Io));
    for _ in 0..6 {
        p.r.wait(600_000);
        assert_eq!(p.whole(&mut g, 1, None), Err(ErrorCode::Io));
    }
    assert_eq!(tries.load(Ordering::Acquire), 1, "no other reader");
    assert_eq!(p.whole(&mut g, 2, None).unwrap().unwrap().1, 7);
    drop(stuck);
    let mut picture = None;
    p.until("it is read", |p| {
        picture = p.whole(&mut g, 1, None).ok().flatten();
        picture.is_some()
    });
    assert_eq!(picture.unwrap().1, 7);
}

/// The computer sleeps while a picture is made, or its engine stands still: the answer is first seen
/// after the time is up. That reader is not stuck, so however often it happens others are read.
#[test]
fn a_reader_whose_answer_is_seen_late_is_not_counted_as_stuck() {
    let names = ["1.png", "2.png", "3.png", "4.png", "5.png"];
    let mut p = pictures(&names);
    let mut g = p.view(1);
    for (n, name) in (1..=4).zip(names) {
        let gate = p.studio.hold(name);
        p.r.wait(1000);
        let asked = g.id();
        g.line.send(piece(n, None, 0)(asked), None).unwrap();
        p.until("it is being read", |p| p.studio.made().len() == n as usize);
        drop(gate);
        // Its answer comes in, with no turn of the loop that looks at it.
        let here = (0..15_000).any(|_| {
            p.r.s.wait_step();
            p.r.s.control().stills_unseen() == 1
        });
        assert!(here, "never read: {n}");
        p.r.wait(3_600_000);
        let mut answer = None;
        p.until("it is answered", |p| {
            p.r.wait(20);
            answer = answer.take().or_else(|| g.answer_to(asked));
            answer.is_some()
        });
        assert_eq!(code(answer.unwrap()), Ok(()), "{n}");
    }
    assert_eq!(p.whole(&mut g, 5, None).unwrap().unwrap().1, b'5');
}

/// A disk that never answers: the wait ends, nothing else waits for it, and after a few such
/// files no more are tried until a reader comes back.
#[test]
fn a_disk_that_does_not_answer_costs_only_its_picture() {
    let names = ["1.png", "2.png", "3.png", "4.png", "5.png"];
    let mut p = pictures(&names);
    // Deaf to being given up, as a thread stuck in the system is.
    let (stuck, held) = crossbeam_channel::bounded::<()>(0);
    let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&started);
    let maker = StillMaker::new(move |_, _, _| {
        count.fetch_add(1, Ordering::AcqRel);
        let _ = held.recv();
        Ok(None)
    });
    let files = std::mem::replace(&mut p.files, tempfile::tempdir().unwrap());
    let cues = (1..)
        .zip(names)
        .map(|(n, name)| video(n, Some(&files.path().join(name))));
    p.r = rig_with(
        cues.collect(),
        |c| c,
        |c| {
            c.still = Some(maker);
            c.picture_probe = Some(probe);
        },
    );
    p.r.s.settle_media();
    let mut g = p.r.join(1, EDIT);
    for n in 1..=5u128 {
        let asked = g.id();
        g.line.send(piece(n, None, 0)(asked), None).unwrap();
        p.until("it is begun or refused", |p| {
            p.r.wait(20);
            started.load(Ordering::Acquire) >= n as usize || n == 5
        });
        if n < 5 {
            assert_eq!(p.r.edit(&mut g, rename(1, &format!("{n}"))), Ok(()));
        }
        p.r.wait(22_000);
        let mut answer = None;
        p.until("it is given up", |_| {
            answer = answer.take().or_else(|| g.answer_to(asked));
            answer.is_some()
        });
        assert_eq!(code(answer.unwrap()), Err(ErrorCode::Io), "{n}");
    }
    assert_eq!(started.load(Ordering::Acquire), 4, "no more are tried");
    drop(stuck);
    p.until("it is tried", |p| {
        p.whole(&mut g, 5, None) == Err(ErrorCode::Unsupported)
    });
    assert_eq!(started.load(Ordering::Acquire), 5);
}

/// 32 pictures are kept, those asked for last.
#[test]
fn the_pictures_kept_are_the_last_asked_for() {
    let names: Vec<String> = (1..=33).map(|n| format!("{n}.png")).collect();
    let mut p = pictures(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut g = p.view(1);
    for n in 1..=32 {
        assert!(matches!(p.piece(&mut g, piece(n, None, 0)), Outcome::Ok(_)));
    }
    p.piece(&mut g, piece(1, None, 0));
    p.piece(&mut g, piece(33, None, 0));
    p.piece(&mut g, piece(1, None, 0));
    assert_eq!(p.studio.made().len(), 33);
    p.piece(&mut g, piece(2, None, 0));
    assert_eq!(p.studio.made().len(), 34, "the one unused for longest went");
}
