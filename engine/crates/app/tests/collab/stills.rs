// SPDX-License-Identifier: GPL-3.0-or-later

//! The picture of a Video cue's file as a computer that joined the show sees it: the app on each
//! computer over a real engine. The stage host is a script (`launch_with_pictures`): decoding is
//! tested with the real one (`crates/video`, `video_cues`).

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use eframe::egui::{Rect, Shape, TextureId, Vec2, vec2};
use openlab_app::geometry::geometry_mut;
use openlab_app::ui::remote_stills;
use openlab_core::first_frame::FirstFrame;
use openlab_core::protocol::WireWarning;
use openlab_core::video_probe::{ProbeReport, StillFormat, VideoCodec};
use openlab_core::{Cue, PlayCount};
use openlab_engine::control::still_reader::to_send;

use super::common::{launch_with_pictures, picture_file};
use super::*;

const WIDE: Vec2 = vec2(1280.0, 800.0);

/// A plain picture of this colour.
fn plain(colour: u8, (width, height): (u32, u32)) -> FirstFrame {
    let pixels = [colour, 255 - colour, 90, 255].repeat((width * height) as usize);
    FirstFrame::new(width, height, pixels).unwrap()
}

fn colour_of(n: usize) -> FirstFrame {
    plain(u8::try_from(n).unwrap(), (320, 180))
}

/// What a joined computer calls the picture as it draws it.
fn name_of(picture: &FirstFrame) -> String {
    format!("still {}", to_send(picture).unwrap().id())
}

fn png(side: u32) -> ProbeReport {
    ProbeReport::Still {
        format: StillFormat::Png,
        width: side,
        height: side / 2,
    }
}

fn movie() -> ProbeReport {
    ProbeReport::Video {
        codec: VideoCodec::H264,
        width: 1920,
        height: 1080,
        fps: 25.0,
        duration: 2.0,
    }
}

impl Pair {
    /// A show on Booth, joined from Laptop with View alone, both with a stage host.
    fn with_pictures() -> Self {
        let (mut pair, address, code) = Self::to_join();
        pair.join_at(&address, &code, false, false);
        pair
    }

    fn to_join() -> (Self, String, String) {
        let computer = |name: &str| {
            let dir = tempfile::tempdir().unwrap();
            let launch = launch_with_pictures(name, dir.path());
            Screen::starting(launch, Look::default(), dir)
        };
        let mut pair = Self {
            booth: computer("Booth"),
            laptop: computer("Laptop"),
        };
        open_show(&mut pair.booth, "Demo");
        // The cues are to play the very files the tests change.
        let setting = WorkspaceSetting::CopyMediaOnAdd { value: false };
        pair.booth.edit(Command::SetWorkspaceSetting { setting });
        let (address, code) = pair.share();
        (pair, address, code)
    }

    /// A file of the show's folder on Booth, where a show keeps its files.
    fn file(&self, name: &str, report: &ProbeReport, picture: &FirstFrame) {
        std::fs::create_dir_all(self.videos()).unwrap();
        picture_file(&self.videos().join(name), report, picture);
    }

    /// A file with the largest picture there is: 35 pieces.
    fn large_file(&self, name: &str) -> FirstFrame {
        let picture = plain(80, (320, 320));
        let square = ProbeReport::Still {
            format: StillFormat::Png,
            width: 640,
            height: 640,
        };
        self.file(name, &square, &picture);
        picture
    }

    fn videos(&self) -> std::path::PathBuf {
        self.booth.dir.path().join("video")
    }

    /// Adds a cue of `kind` at the end of the list, as `change` leaves it.
    fn add(&mut self, n: u128, kind: &str, change: impl FnOnce(&mut Cue)) {
        let ws = self.booth.store().workspace();
        let list = &ws.cue_lists[0];
        let mut cue = openlab_app::cues::new_cue(kind, ws, None).unwrap();
        (cue.id, cue.name) = (cue_id(n), format!("cue {n}"));
        change(&mut cue);
        let at = Position {
            list: list.id,
            parent: None,
            index: list.cues.len(),
        };
        self.booth.edit(Command::AddCue {
            at,
            cue,
            auto_number: false,
        });
    }

    fn add_video(&mut self, n: u128, file: &str) {
        self.add(n, "video", |cue| set_file(cue, file));
    }

    /// Until Laptop knows the pictures of these cues' files.
    fn until_read(&mut self, cues: std::ops::RangeInclusive<u128>) {
        self.until("the files are read", |_, l| {
            (cues.clone()).all(|n| {
                let read = l.store().durations.get(&cue_id(n));
                read.is_some_and(|d| d.picture.is_some())
            })
        });
    }

    /// Selects the cue on Laptop and opens its Geometry tab.
    fn geometry(&mut self, n: u128) {
        select(&mut self.laptop, cue_id(n));
        self.laptop.click(strings::GEOMETRY);
    }

    /// Pictures Booth has made for Laptop.
    fn made(&self) -> usize {
        std::fs::read_to_string(self.booth.dir.path().join("starts"))
            .map_or(0, |starts| starts.lines().count())
    }

    /// Until some of a picture of 35 pieces has come to Laptop, and not all.
    fn until_on_its_way(&mut self) {
        self.until("some of it is there", |_, l| {
            remote_stills::counts(&l.h.ctx).2 > 0
        });
        let (kept, _, arrived) = remote_stills::counts(&self.laptop.h.ctx);
        assert!(kept == 0 && arrived < 320 * 320 * 4, "{arrived} bytes");
    }

    fn until_drawn(&mut self, picture: &FirstFrame) {
        let name = name_of(picture);
        self.until("the picture", |_, l| {
            drawn_still(l).is_some_and(|(drawn, _)| drawn == name)
        });
    }
}

fn set_file(cue: &mut Cue, file: &str) {
    if let CueKind::Video { media, .. } = &mut cue.kind {
        *media = Some(MediaRef::new(format!("video/{file}")));
    }
}

fn preview(s: &Screen) -> Option<Rect> {
    let labels = [strings::STAGE_PREVIEW, strings::FADE_PREVIEW];
    let mut nodes = labels.iter().flat_map(|l| s.h.query_all_by_label(l));
    nodes.next().map(|n| n.rect())
}

/// The picture drawn in the Geometry preview: its name, and where in the preview.
fn drawn_still(s: &Screen) -> Option<(String, Rect)> {
    let preview = preview(s)?;
    let textures = s.h.ctx.tex_manager();
    s.h.output().shapes.iter().find_map(|c| match &c.shape {
        Shape::Mesh(m) if m.texture_id != TextureId::default() => {
            let name = textures.read().meta(m.texture_id)?.name.clone();
            let ours = name.starts_with("still ") || name.starts_with("first frame ");
            assert!(!ours || preview.contains_rect(c.clip_rect), "clipped");
            ours.then(|| (name, m.calc_bounds().translate(-preview.min.to_vec2())))
        }
        _ => None,
    })
}

/// The outline is drawn, named by the file and by nothing of its path.
fn outlined(s: &Screen, file: &str) -> bool {
    let words = s.drawn_words();
    drawn_still(s).is_none() && words.iter().any(|(w, ..)| w == file)
}

/// Flow 1: A still image, with View alone: the outline named by the file first, then the picture,
/// where the show computer has it.
#[test]
fn flow_1_a_still_images_picture_follows_its_outline_where_the_host_has_it() {
    let mut pair = Pair::with_pictures();
    let picture = colour_of(10);
    pair.file("moon.png", &png(640), &picture);
    pair.add(10, "video", |cue| {
        set_file(cue, "moon.png");
        let g = geometry_mut(&mut cue.kind).unwrap();
        g.fill_stage = false;
        (g.translation.x, g.translation.y) = (200.0, -100.0);
    });
    pair.until_read(10..=10);
    pair.geometry(10);
    assert!(outlined(&pair.laptop, "moon.png"), "first the outline");
    pair.until_drawn(&picture);

    select(&mut pair.booth, cue_id(10));
    pair.booth.click(strings::GEOMETRY);
    pair.until("the host's own", |b, _| drawn_still(b).is_some());
    let (ours, theirs) = (&pair.laptop, &pair.booth);
    // The strip over the remote window leaves its preview the same size.
    assert_eq!(
        preview(ours).unwrap().size(),
        preview(theirs).unwrap().size()
    );
    assert_eq!(drawn_still(ours).unwrap().1, drawn_still(theirs).unwrap().1);
    assert_eq!(pair.made(), 1);
}

/// Flow 2: A movie, then a Fade aimed at it: its first frame on both tabs, made once.
#[test]
fn flow_2_a_movie_and_the_fade_aimed_at_it_show_its_first_frame() {
    let mut pair = Pair::with_pictures();
    let picture = colour_of(20);
    pair.file("rain.mov", &movie(), &picture);
    pair.add_video(10, "rain.mov");
    pair.add(11, "fade", |cue| {
        if let CueKind::Fade { target, .. } = &mut cue.kind {
            *target = Some(cue_id(10));
        }
    });
    pair.until_read(10..=10);
    pair.geometry(10);
    pair.until_drawn(&picture);
    pair.geometry(11);
    pair.until_drawn(&picture);
    assert!(pair.laptop.shows(strings::FADE_PREVIEW));
    assert_eq!(pair.made(), 1);
}

/// Flow 3: A movie loops on the host: its first frame appears on the other computer and stays, and
/// the cue plays on, on time.
#[test]
fn flow_3_a_looping_movie_shows_its_first_frame_and_plays_on() {
    let mut pair = Pair::with_pictures();
    let picture = colour_of(30);
    pair.file("loop.mov", &movie(), &picture);
    pair.add(10, "video", |cue| {
        set_file(cue, "loop.mov");
        if let CueKind::Video { timing, .. } = &mut cue.kind {
            timing.last_slice_play_count = PlayCount::Endless;
        }
    });
    pair.until_read(10..=10);
    let row = pair.booth.row("cue 10").center();
    pair.booth.click_at(row, NONE);
    pair.booth.settle();
    pair.booth.key(NONE, Key::Space);
    pair.booth.advance(1.0);
    let elapsed = |s: &Screen| s.store().progress.get(&cue_id(10)).map(|p| p.elapsed);
    let before = elapsed(&pair.booth).expect("it plays");
    pair.geometry(10);
    pair.until_drawn(&picture);
    let shown = drawn_still(&pair.laptop);
    for _ in 0..5 {
        pair.booth.advance(1.0);
        pair.laptop.settle();
        assert_eq!(drawn_still(&pair.laptop), shown, "it stays still");
    }
    assert_eq!(pair.booth.state_of(10), WireCueState::Running);
    let played = elapsed(&pair.booth).unwrap() - before;
    assert!((played - 5.0).abs() < 0.2, "{played}");
    assert_eq!(pair.made(), 1);
}

/// Flow 4: Stepping quickly through 50 Video cues: no cue is ever shown another's picture, the last
/// one's appears, and the host has not read every file on the way.
#[test]
fn flow_4_stepping_through_50_cues_never_shows_a_wrong_picture() {
    let mut pair = Pair::with_pictures();
    let cues = 101..=150u128;
    for n in cues.clone() {
        let name = format!("{n}.png");
        pair.file(&name, &png(640), &colour_of(n as usize));
        pair.add_video(n, &name);
    }
    pair.until_read(cues.clone());
    pair.geometry(101);
    let right = |s: &Screen| {
        let cue = s.window().selection.one().unwrap();
        let n = cues.clone().find(|n| cue_id(*n) == cue).unwrap();
        let name = name_of(&colour_of(n as usize));
        assert!(drawn_still(s).is_none_or(|(drawn, _)| drawn == name));
        assert!(remote_stills::counts(&s.h.ctx).1 <= 2, "requests under way");
    };
    for n in cues.clone() {
        let key = pair.laptop.window().key;
        let app = pair.laptop.h.state_mut();
        app.window_mut(key).unwrap().selection.set(cue_id(n));
        for _ in 0..4 {
            pair.laptop.frame();
            right(&pair.laptop);
        }
    }
    pair.until("the last cue's picture", |_, l| {
        right(l);
        drawn_still(l).is_some()
    });
    assert!(pair.made() < 25, "{} were read", pair.made());
}

/// Flow 5: The window made narrow until the preview hides, then wide: the picture is back, whole.
#[test]
fn flow_5_the_picture_returns_whole_when_a_narrow_window_is_widened() {
    let mut pair = Pair::with_pictures();
    let picture = colour_of(50);
    pair.file("moon.png", &png(640), &picture);
    pair.add_video(10, "moon.png");
    pair.until_read(10..=10);
    pair.geometry(10);
    pair.until_drawn(&picture);
    let before = drawn_still(&pair.laptop);
    let mut width = WIDE.x;
    while preview(&pair.laptop).is_some() {
        width -= 40.0;
        assert!(width > 300.0, "it never hides");
        pair.laptop.h.set_size(vec2(width, WIDE.y));
        pair.laptop.settle();
    }
    pair.laptop.h.set_size(WIDE);
    pair.laptop.settle();
    assert_eq!(drawn_still(&pair.laptop), before);
    // Asked about again, it is the same: nothing is made or sent.
    pair.until("the answer", |_, l| remote_stills::counts(&l.h.ctx).1 == 0);
    assert_eq!(drawn_still(&pair.laptop), before);
    assert_eq!(pair.made(), 1);
}

/// Flow 6: The file goes missing on the host: the outline with its name and the cue's usual mark; put
/// back, the picture appears.
#[test]
fn flow_6_a_missing_file_is_an_outline_until_it_is_put_back() {
    let mut pair = Pair::with_pictures();
    let picture = colour_of(60);
    pair.add_video(10, "moon.png");
    pair.until("it is missing", |_, l| l.shows("cue 10, broken"));
    pair.geometry(10);
    assert!(outlined(&pair.laptop, "moon.png"));
    pair.file("moon.png", &png(640), &picture);
    pair.until_drawn(&picture);
    std::fs::remove_file(pair.videos().join("moon.png")).unwrap();
    pair.until("it is missing again", |_, l| l.shows("cue 10, broken"));
    assert!(outlined(&pair.laptop, "moon.png"), "nothing old is drawn");
    pair.file("moon.png", &png(640), &picture);
    pair.until_drawn(&picture);
}

/// A disk on the host stops answering, as its warning says: the picture that is here stays, nothing
/// is asked for, and what is not here comes once the disk answers.
#[test]
fn a_picture_stays_while_the_hosts_disk_does_not_answer() {
    let mut pair = Pair::with_pictures();
    let (seen, new) = (colour_of(61), colour_of(62));
    pair.file("seen.png", &png(640), &seen);
    pair.file("new.png", &png(640), &new);
    pair.add_video(10, "seen.png");
    pair.add_video(11, "new.png");
    pair.until_read(10..=11);
    pair.geometry(10);
    pair.until_drawn(&seen);
    let warn = |s: &mut Screen, codes: &[&str]| {
        let notice = |code: &&str| WireWarning::notice(code, "it does not answer".into(), None);
        let warnings = codes.iter().map(notice).collect();
        let app = s.h.state_mut();
        let key = app.windows()[0].key;
        let doc = app.client.doc_mut(key).unwrap();
        doc.receive(ServerMessage::Warnings { warnings });
        s.settle();
    };
    warn(&mut pair.laptop, &["media_volume_not_responding"]);
    assert_eq!(drawn_still(&pair.laptop).unwrap().0, name_of(&seen));
    pair.geometry(11);
    assert!(outlined(&pair.laptop, "new.png"));
    pair.geometry(10);
    assert_eq!(drawn_still(&pair.laptop).unwrap().0, name_of(&seen));
    assert_eq!(remote_stills::counts(&pair.laptop.h.ctx).1, 0, "not asked");
    pair.geometry(11);
    warn(&mut pair.laptop, &[]);
    pair.until_drawn(&new);
}

/// Flow 7: The file is replaced under its name: selecting another cue and coming back shows the new
/// picture.
#[test]
fn flow_7_a_replaced_file_shows_its_new_picture_on_return() {
    let mut pair = Pair::with_pictures();
    let (old, new) = (colour_of(70), colour_of(71));
    pair.file("moon.png", &png(640), &old);
    pair.add_video(10, "moon.png");
    pair.until_read(10..=10);
    pair.geometry(10);
    pair.until_drawn(&old);
    select(&mut pair.laptop, cue_id(1));
    pair.file("moon.png", &png(800), &new);
    pair.until("the host has seen it", |_, l| {
        l.store().durations[&cue_id(10)].picture == Some(png(800))
    });
    pair.geometry(10);
    pair.until_drawn(&new);
}

/// A network between the two that can be cut, or carry no more to Laptop than it is let.
#[derive(Clone, Default)]
struct Cable {
    cut: Arc<AtomicBool>,
    ends: Arc<Mutex<Vec<TcpStream>>>,
    /// Bytes still let through to Laptop; `None`: all of them.
    room: Arc<(Mutex<Option<usize>>, Condvar)>,
    /// Bytes that came to Laptop.
    carried: Arc<AtomicUsize>,
}

impl Cable {
    /// The address of a port whose connections go on to `address`.
    fn to(&self, address: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = listener.local_addr().unwrap().to_string();
        let (me, address) = (self.clone(), address.to_owned());
        std::thread::spawn(move || {
            for here in listener.incoming().map_while(Result::ok) {
                if me.cut.load(Ordering::Acquire) {
                    continue;
                }
                let Ok(there) = TcpStream::connect(&address) else {
                    continue;
                };
                let ends = || (here.try_clone().unwrap(), there.try_clone().unwrap());
                let ((from, to), slow) = (ends(), me.clone());
                std::thread::spawn(move || carry(from, to, |all| all));
                let (to, from) = ends();
                std::thread::spawn(move || carry(from, to, |all| slow.let_through(all)));
                me.ends.lock().unwrap().extend([here, there]);
            }
        });
        near
    }

    fn cut(&self) {
        self.cut.store(true, Ordering::Release);
        for end in self.ends.lock().unwrap().drain(..) {
            let _ = end.shutdown(Shutdown::Both);
        }
    }

    /// Waits until some of `all` bytes may go on to Laptop: how many.
    fn let_through(&self, all: usize) -> usize {
        let (room, changed) = &*self.room;
        let mut room = room.lock().unwrap();
        while *room == Some(0) {
            room = changed.wait(room).unwrap();
        }
        let now = all.min(room.unwrap_or(all));
        *room = room.map(|room| room - now);
        self.carried.fetch_add(now, Ordering::AcqRel);
        now
    }

    fn set_room(&self, room: Option<usize>) {
        *self.room.0.lock().unwrap() = room;
        self.room.1.notify_all();
    }

    fn mend(&self) {
        self.cut.store(false, Ordering::Release);
    }
}

fn carry(mut from: TcpStream, mut to: TcpStream, let_through: impl Fn(usize) -> usize) {
    let mut chunk = [0; 16 * 1024];
    'link: while let Ok(n @ 1..) = from.read(&mut chunk) {
        let mut sent = 0;
        while sent < n {
            let now = let_through(n - sent);
            if to.write_all(&chunk[sent..sent + now]).is_err() {
                break 'link;
            }
            sent += now;
        }
    }
    let _ = to.shutdown(Shutdown::Both);
}

/// A picture is asked for just as the cue has no file for a moment on the host, and the app hears of
/// all of it at once: the refusal, and that the file is back → it asks again, and the picture
/// appears. What really has no picture is asked for once.
#[test]
fn a_file_taken_away_and_put_back_shows_its_picture() {
    let (mut pair, address, code) = Pair::to_join();
    let cable = Cable::default();
    pair.join_at(&cable.to(&address), &code, false, false);
    let picture = colour_of(75);
    pair.file("moon.png", &png(640), &picture);
    pair.add_video(10, "moon.png");
    let mut hap = movie();
    if let ProbeReport::Video { codec, .. } = &mut hap {
        *codec = VideoCodec::Hap;
    }
    pair.file("none.mov", &hap, &picture);
    pair.add_video(11, "none.mov");
    pair.until_read(10..=11);
    let media = |value| Command::SetCueProperty {
        id: cue_id(10),
        property: openlab_core::CueProperty::Media { value },
    };
    cable.set_room(Some(0));
    pair.booth.edit(media(None));
    // As `geometry` does, with no answer to wait for.
    let key = pair.laptop.window().key;
    let app = pair.laptop.h.state_mut();
    app.window_mut(key).unwrap().selection.set(cue_id(10));
    pair.laptop.frame();
    let tab = pair.laptop.by_role(Role::Tab, strings::GEOMETRY).unwrap();
    pair.laptop.click_at(tab, NONE);
    let asked = |s: &Screen| remote_stills::counts(&s.h.ctx).1;
    assert_eq!(asked(&pair.laptop), 1);
    // The host has answered it by the time it has done these.
    for n in 0..20 {
        let property = openlab_core::CueProperty::Notes {
            value: format!("{n}"),
            runs: Vec::new(),
        };
        pair.booth.edit(Command::SetCueProperty {
            id: cue_id(1),
            property,
        });
    }
    pair.booth
        .edit(media(Some(MediaRef::new("video/moon.png"))));
    pair.booth.until("it is read again", |s| {
        let read = s.store().durations.get(&cue_id(10));
        read.is_some_and(|d| d.picture.is_some())
    });
    cable.set_room(None);
    pair.laptop.wait_unframed("all of it", |_| true);
    pair.until_drawn(&picture);

    pair.geometry(11);
    pair.until("it is refused", |_, l| asked(l) == 0);
    for _ in 0..20 {
        pair.laptop.wait();
        pair.laptop.frame();
        assert_eq!(asked(&pair.laptop), 0, "asked again");
    }
    assert!(outlined(&pair.laptop, "none.mov"));
}

/// Flow 8: The link drops while a picture is on its way: the outline and the banner, no half picture;
/// once it is back the picture appears.
#[test]
fn flow_8_a_link_dropped_on_the_way_leaves_no_half_picture() {
    let (mut pair, address, code) = Pair::to_join();
    let cable = Cable::default();
    let near = cable.to(&address);
    pair.join_at(&near, &code, false, false);
    let picture = pair.large_file("moon.png");
    pair.add_video(10, "moon.png");
    pair.until_read(10..=10);
    pair.geometry(10);
    pair.until_on_its_way();
    cable.cut();
    pair.until("the link is down", |_, l| l.doc().link_down());
    assert!(outlined(&pair.laptop, "moon.png"));
    assert!(pair.laptop.shows("No connection to Booth"));
    cable.mend();
    pair.until_drawn(&picture);
    assert!(!pair.laptop.shows("No connection to Booth"));
    assert_eq!(pair.made(), 1);
}

/// Flow 9: Show Mode on the host, the inspector in a window of its own as it is hidden otherwise: a
/// cue seen before keeps its picture, one never seen shows its outline and nothing is read for it;
/// leaving Show Mode brings it.
#[test]
fn flow_9_in_show_mode_only_pictures_already_there_are_shown() {
    let mut pair = Pair::with_pictures();
    let (seen, new) = (colour_of(90), colour_of(91));
    pair.file("seen.png", &png(640), &seen);
    pair.file("new.png", &png(640), &new);
    pair.add_video(10, "seen.png");
    pair.add_video(11, "new.png");
    pair.until_read(10..=11);
    select(&mut pair.laptop, cue_id(10));
    pair.laptop.click_button(strings::POP_OUT);
    pair.laptop.settle();
    pair.geometry(10);
    pair.until_drawn(&seen);
    set_show_mode(&mut pair, true);
    pair.geometry(11);
    pair.until("it is answered", |_, l| {
        remote_stills::counts(&l.h.ctx).1 == 0
    });
    assert!(outlined(&pair.laptop, "new.png"));
    pair.geometry(10);
    assert_eq!(drawn_still(&pair.laptop).unwrap().0, name_of(&seen));
    pair.geometry(11);
    pair.until("it is answered", |_, l| {
        remote_stills::counts(&l.h.ctx).1 == 0
    });
    assert_eq!(pair.made(), 1, "no process");
    set_show_mode(&mut pair, false);
    pair.until_drawn(&new);
}

/// Flow 10: A slow network with a picture on its way: GO and Stop reach the host with nothing of the
/// picture getting through at all, and their news waits behind one piece of it at most, not
/// behind the picture. Told in bytes, as a test has no clock: a piece takes 0.13 s at 1 Mbit/s,
/// the picture 4.6 s.
#[test]
fn flow_10_on_a_slow_link_go_and_stop_wait_for_no_picture() {
    let (mut pair, address, code) = Pair::to_join();
    let cable = Cable::default();
    let near = cable.to(&address);
    pair.join_at(&near, &code, false, true);
    let picture = pair.large_file("moon.png");
    pair.add_video(10, "moon.png");
    pair.until_read(10..=10);
    // The cue stays selected as GO moves the playhead on.
    pair.laptop.menu(menu::VIEW, words::FOLLOW);
    pair.geometry(10);
    pair.until_on_its_way();

    let runs = |s: &Screen| s.state_of(1) == WireCueState::Running;
    for (key, on) in [(Key::Space, true), (Key::Escape, false)] {
        cable.set_room(Some(0));
        pair.laptop.key_unanswered(NONE, key);
        pair.until("the host does it", |b, _| runs(b) == on);
        assert_ne!(runs(&pair.laptop), on, "nothing got through");
        assert!(drawn_still(&pair.laptop).is_none(), "it is on its way");
        let before = cable.carried.load(Ordering::Acquire);
        pair.until("the news of it", |_, l| {
            cable.set_room(Some(512));
            runs(l) == on
        });
        let waited = cable.carried.load(Ordering::Acquire) - before;
        assert!(waited < 32 * 1024, "behind {waited} bytes");
        cable.set_room(None);
    }
    pair.until_drawn(&picture);
}
