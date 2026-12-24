// SPDX-License-Identifier: GPL-3.0-or-later

//! The small pictures the Geometry previews draw of Video cues' files: a still, or a movie's
//! first frame, as the macOS app draws them. This process never opens such a file: a throwaway
//! stage host process (`openlab-stage --frame`) decodes it and sends the picture back, one at a
//! time, from a thread of its own, so a damaged file or a dead disk costs only its picture. Until
//! a picture is in, and when there is none, the preview draws the outline and the name.
//!
//! A picture is kept by its file's path, size and time changed, so going from cue to cue starts
//! no process for a file already seen.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use openlab_core::first_frame::{FirstFrame, HEAD, pixel_bytes};
use openlab_core::video_probe::ProbeReport;

use crate::applog;

/// Files kept at once; past it the one drawn longest ago is let go.
const MOST_KEPT: usize = 32;
/// How long one file may take, its look on the disk included, before its process is killed.
const LIMIT: Duration = Duration::from_secs(20);
/// How long after that the thread itself is given up (a disk that never answers holds it), so
/// that other files get their pictures.
const GRACE: Duration = Duration::from_secs(2);
/// Threads that may be held by such disks before no more are started.
const MOST_HELD: usize = 4;

/// A file as it was when it was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    changed: Option<SystemTime>,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let about = std::fs::metadata(path).ok()?;
        about.is_file().then(|| Self {
            bytes: about.len(),
            changed: about.modified().ok(),
        })
    }
}

/// A file to draw: which it is, and whether it is a still (else a movie).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Wanted {
    path: String,
    still: bool,
}

/// A file in a preview, as the engine read it, and whether it has been looked at since the
/// preview began to show it.
struct Shown {
    file: Wanted,
    probe: ProbeReport,
    looked: bool,
}

struct Kept {
    file: Wanted,
    stamp: Stamp,
    /// None: it gives no picture.
    picture: Option<TextureHandle>,
}

/// A file's picture, or why it gives none.
type Picture = Result<FirstFrame, String>;

/// What a look at a file came to.
enum Found {
    /// As it was when last read.
    Same,
    Read(Stamp, Picture),
    /// Not there, not answering in time, or its process could not start: nothing to keep.
    Nothing(String),
}

struct Asked {
    file: Wanted,
    since: Instant,
    answer: mpsc::Receiver<Found>,
}

#[derive(Default)]
struct Frames {
    /// The stage host's program; none: no file has a picture.
    host: Option<PathBuf>,
    /// The one drawn longest ago first.
    kept: Vec<Kept>,
    asked: Option<Asked>,
    /// What each preview last showed.
    shown: HashMap<egui::Id, Shown>,
    /// Held by every look's thread while it runs.
    running: Arc<()>,
}

type Shared = Arc<Mutex<Frames>>;

fn shared(ctx: &egui::Context) -> Shared {
    let id = egui::Id::unique("first-frames");
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Shared>(id).clone())
}

/// The program that reads the files: the stage host beside `engine`.
pub fn set_host(ctx: &egui::Context, engine: &Path) {
    let name = format!("openlab-stage{}", std::env::consts::EXE_SUFFIX);
    let frames = shared(ctx);
    let mut frames = frames.lock().unwrap_or_else(PoisonError::into_inner);
    frames.host = Some(engine.with_file_name(name));
}

/// The picture of the file the preview `at` shows (its path, and what the engine read it to be),
/// once it is known. A file is looked at when a preview begins to show it or the engine reads it
/// to be something else, unless it is `held` (the engine reports it missing, or its disk not
/// answering). Never reads a file on the calling thread.
pub fn picture(
    ctx: &egui::Context,
    at: egui::Id,
    file: Option<(String, &ProbeReport)>,
    held: bool,
) -> Option<TextureHandle> {
    let frames = shared(ctx);
    let mut frames = frames.lock().unwrap_or_else(PoisonError::into_inner);
    frames.collect(ctx, Instant::now());
    let Some((path, probe)) = file else {
        frames.shown.remove(&at);
        return None;
    };
    let still = matches!(probe, ProbeReport::Still { .. });
    let file = Wanted { path, still };
    let looked =
        (frames.shown.get(&at)).is_some_and(|s| s.looked && s.file == file && s.probe == *probe);
    if !looked {
        let shown = Shown {
            looked: !held && frames.ask(ctx, &file),
            file: file.clone(),
            probe: probe.clone(),
        };
        frames.shown.insert(at, shown);
    }
    let place = frames.kept.iter().position(|k| k.file == file)?;
    // Drawn now: the last to be let go.
    let kept = frames.kept.remove(place);
    let picture = kept.picture.clone();
    frames.kept.push(kept);
    picture
}

impl Frames {
    /// Takes in the answer of the look under way, and gives up one that has had its time.
    fn collect(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(asked) = &self.asked else {
            return;
        };
        let found = match asked.answer.try_recv() {
            Ok(found) => found,
            Err(mpsc::TryRecvError::Empty) => {
                let left = (LIMIT + GRACE).checked_sub(now.saturating_duration_since(asked.since));
                if let Some(left) = left.filter(|left| !left.is_zero()) {
                    ctx.request_repaint_after(left);
                    return;
                }
                Found::Nothing("its disk does not answer".into())
            }
            Err(mpsc::TryRecvError::Disconnected) => Found::Nothing("its look ended".into()),
        };
        let Some(Asked { file, .. }) = self.asked.take() else {
            return;
        };
        match found {
            Found::Same => {}
            Found::Read(stamp, read) => {
                let picture = match read {
                    Ok(frame) => Some(texture(ctx, &file.path, &frame)),
                    Err(why) => {
                        note(&file.path, &why);
                        None
                    }
                };
                self.kept.retain(|k| k.file != file);
                self.kept.push(Kept {
                    file,
                    stamp,
                    picture,
                });
                let over = self.kept.len().saturating_sub(MOST_KEPT);
                self.kept.drain(..over);
            }
            // What is kept is of a file that may be gone or changed: not drawn.
            Found::Nothing(why) => {
                note(&file.path, &why);
                self.kept.retain(|k| k.file != file);
            }
        }
    }

    /// Looks at `file` on a thread of its own, which asks for a frame when it is done. False
    /// while another look is under way: asked again at the next frame, which its end brings.
    fn ask(&mut self, ctx: &egui::Context, file: &Wanted) -> bool {
        let Some(host) = self.host.clone() else {
            return true;
        };
        if self.asked.is_some() || Arc::strong_count(&self.running) > MOST_HELD {
            return false;
        }
        let (tx, answer) = mpsc::channel();
        let since = Instant::now();
        let known = (self.kept.iter())
            .find(|k| k.file == *file)
            .map(|k| k.stamp);
        let (wanted, waker, running) = (file.clone(), ctx.clone(), Arc::clone(&self.running));
        let thread = std::thread::Builder::new()
            .name("first frame".into())
            .spawn(move || {
                let found = look(&wanted, known, since + LIMIT, |left| {
                    read(&host, &wanted, left)
                });
                drop(running);
                // The receiver may be gone with its app; nothing waits then.
                let _ = tx.send(found);
                waker.request_repaint();
            });
        match thread {
            Ok(_) => {
                self.asked = Some(Asked {
                    file: file.clone(),
                    since,
                    answer,
                });
            }
            Err(e) => note(&file.path, &format!("no thread to read it on: {e}")),
        }
        true
    }
}

fn note(path: &str, why: &str) {
    applog::log(&format!("preview: no picture of {path}: {why}"));
}

fn texture(ctx: &egui::Context, path: &str, frame: &FirstFrame) -> TextureHandle {
    let (w, h) = frame.size();
    let image = ColorImage::from_rgba_premultiplied([w as usize, h as usize], frame.rgba());
    ctx.load_texture(
        format!("first frame of {path}"),
        image,
        TextureOptions::LINEAR,
    )
}

/// Looks at the file on its disk and has it `read`, within what is left until `end`, unless it is
/// as `known`.
fn look(
    file: &Wanted,
    known: Option<Stamp>,
    end: Instant,
    read: impl FnOnce(Duration) -> Result<Picture, String>,
) -> Found {
    let Some(stamp) = Stamp::of(Path::new(&file.path)) else {
        return Found::Nothing("it is not there".into());
    };
    if known == Some(stamp) {
        return Found::Same;
    }
    // A disk slow to answer has used some or all of the time: its process gets the rest, so it
    // has always ended before another is started.
    let left = end.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Found::Nothing("its disk did not answer in time".into());
    }
    match read(left) {
        Ok(read) => Found::Read(stamp, read),
        Err(why) => Found::Nothing(why),
    }
}

/// Runs `host --frame` on the file and reads what it writes, or says why nothing is known of it (the process did not start or did not answer within
/// `limit`; it is killed then).
fn read(host: &Path, file: &Wanted, limit: Duration) -> Result<Picture, String> {
    let started = Instant::now();
    let mut command = Command::new(host);
    command
        .arg("--frame")
        .arg(if file.still { "still" } else { "movie" })
        .arg(&file.path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW` (no console opens over the show) and
        /// `BELOW_NORMAL_PRIORITY_CLASS` (the show's own programs go first).
        const QUIET: u32 = 0x0800_0000 | 0x4000;
        command.creation_flags(QUIET);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("the stage host did not start: {e}"))?;
    let Some(out) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("the stage host has no output".into());
    };
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new()
        .name("first frame output".into())
        .spawn(move || {
            let _ = tx.send(take(out));
        });
    let answer = match reader {
        Ok(_) => rx
            .recv_timeout(limit.saturating_sub(started.elapsed()))
            .map_err(|_| "it was not read in time".to_owned()),
        Err(e) => Err(format!("no thread to read it on: {e}")),
    };
    // Ended or not, the process goes now: its picture is read, or it has had its time.
    let _ = child.kill();
    let _ = child.wait();
    Ok(answer?.ok_or_else(|| "it cannot be drawn".into()))
}

/// The picture on `out`: no more is read than its size says, and none for a size it may not
/// have. Its end is not waited for: another process may hold the pipe open.
fn take(mut out: impl Read) -> Option<FirstFrame> {
    let mut head = [0; HEAD];
    out.read_exact(&mut head).ok()?;
    let mut pixels = vec![0; pixel_bytes(&head)?];
    out.read_exact(&mut pixels).ok()?;
    FirstFrame::from_bytes(&head, pixels)
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt;

    use openlab_core::video_probe::StillFormat;

    use super::*;

    /// A stand-in stage host: a shell script that notes each start in `starts`, then runs `body`.
    struct Host {
        dir: tempfile::TempDir,
    }

    /// A picture of 2 by 1 pixels as the stage host writes it.
    const PICTURE: &str = r"printf 'OLF1\002\000\000\000\001\000\000\000abcdefgh'";

    impl Host {
        fn new(body: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let program = dir.path().join("openlab-stage");
            let starts = dir.path().join("starts");
            let script = format!("#!/bin/sh\necho \"$2\" >> '{}'\n{body}\n", starts.display());
            std::fs::write(&program, script).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { dir }
        }

        fn file(&self, name: &str) -> String {
            let path = self.dir.path().join(name);
            std::fs::write(&path, name).unwrap();
            path.to_str().unwrap().to_owned()
        }

        fn starts(&self) -> usize {
            std::fs::read_to_string(self.dir.path().join("starts")).map_or(0, |s| s.lines().count())
        }

        fn read(&self, limit: Duration) -> Result<Picture, String> {
            let file = Wanted {
                path: self.file("clip.mov"),
                still: false,
            };
            read(&self.dir.path().join("openlab-stage"), &file, limit)
        }
    }

    const STILL: ProbeReport = ProbeReport::Still {
        format: StillFormat::Png,
        width: 2,
        height: 1,
    };

    /// What the preview draws of `path` once every look it asked for has answered.
    fn drawn(ctx: &egui::Context, path: &str, held: bool) -> bool {
        let at = egui::Id::unique("preview");
        loop {
            let found = picture(ctx, at, Some((path.to_owned(), &STILL)), held);
            if shared(ctx).lock().unwrap().asked.is_none() {
                return found.is_some();
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_picture_comes_across_and_anything_else_gives_none() {
        let _starts = crate::processes::tests::no_starts();
        let picture = Host::new(PICTURE).read(LIMIT).unwrap().unwrap();
        assert_eq!((picture.size(), picture.rgba()), ((2, 1), &b"abcdefgh"[..]));
        // It ended with nothing, was cut short, sent something else, or a size past the most.
        for body in [
            "exit 1",
            "kill -SEGV $$",
            r"printf 'OLF1\002\000\000\000\001\000\000\000abc'",
            "yes",
            r"printf 'OLF1\377\377\000\000\001\000\000\000'; yes",
        ] {
            assert!(Host::new(body).read(LIMIT).unwrap().is_err(), "{body}");
        }
        // One that goes on after its picture is not waited for, and one that never answers is
        // killed when its time is up: neither is taken as what the file is.
        let picture = Host::new(&format!("{PICTURE}; exec sleep 600")).read(LIMIT);
        assert!(picture.unwrap().is_ok());
        assert!(Host::new("exec sleep 600").read(Duration::ZERO).is_err());
        let nowhere = Wanted {
            path: "clip.mov".into(),
            still: false,
        };
        assert!(read(Path::new("/no/openlab-stage"), &nowhere, LIMIT).is_err());
    }

    #[test]
    fn a_file_already_seen_starts_no_process_until_it_changes() {
        let _starts = crate::processes::tests::no_starts();
        let host = Host::new(PICTURE);
        let ctx = egui::Context::default();
        set_host(&ctx, &host.dir.path().join("openlab-engine"));
        let (first, second) = (host.file("a.png"), host.file("b.png"));
        for _ in 0..3 {
            assert!(drawn(&ctx, &first, false));
            assert!(drawn(&ctx, &second, false));
        }
        assert_eq!(host.starts(), 2);
        // Another picture in its place is read when it is shown again.
        std::fs::write(&first, "another, longer").unwrap();
        assert!(drawn(&ctx, &first, false));
        assert_eq!(host.starts(), 3);
        // Gone: no picture, and no process for a file that is not there.
        assert!(drawn(&ctx, &second, false));
        std::fs::remove_file(&first).unwrap();
        assert!(!drawn(&ctx, &first, false));
        assert_eq!(host.starts(), 3);
        // Never more than the most are kept.
        for n in 0..=MOST_KEPT {
            assert!(drawn(&ctx, &host.file(&format!("{n}.png")), false));
        }
        assert_eq!(shared(&ctx).lock().unwrap().kept.len(), MOST_KEPT);
    }

    #[test]
    fn a_file_that_gives_no_picture_is_tried_once_and_one_held_back_not_at_all() {
        let _starts = crate::processes::tests::no_starts();
        let host = Host::new("exit 1");
        let ctx = egui::Context::default();
        let (bad, held) = (host.file("a.png"), host.file("b.png"));
        // No program to read it with.
        assert!(!drawn(&ctx, &bad, false));
        set_host(&ctx, &host.dir.path().join("openlab-engine"));
        assert!(!drawn(&ctx, &held, true));
        assert_eq!(host.starts(), 0);
        // Its disk answers again while it is shown.
        assert!(!drawn(&ctx, &held, false));
        for _ in 0..3 {
            assert!(!drawn(&ctx, &bad, false));
            assert!(!drawn(&ctx, &held, false));
        }
        assert_eq!(host.starts(), 2);
    }

    #[test]
    fn a_look_that_never_answers_is_given_up_and_others_go_on() {
        let _starts = crate::processes::tests::no_starts();
        let host = Host::new(PICTURE);
        let ctx = egui::Context::default();
        set_host(&ctx, &host.dir.path().join("openlab-engine"));
        let file = host.file("a.png");
        let frames = shared(&ctx);
        let dead = Wanted {
            path: "/dead/share.png".into(),
            still: true,
        };
        // Its answer is lost, as one a disk never gives.
        let (_silent, answer) = mpsc::channel();
        let since = {
            let mut frames = frames.lock().unwrap();
            assert!(frames.ask(&ctx, &dead));
            let asked = frames.asked.as_mut().unwrap();
            asked.answer = answer;
            asked.since
        };
        let at = egui::Id::unique("preview");
        assert!(picture(&ctx, at, Some((file.clone(), &STILL)), false).is_none());
        assert_eq!(host.starts(), 0, "one at a time");
        frames.lock().unwrap().collect(&ctx, since + LIMIT + GRACE);
        assert!(drawn(&ctx, &file, false));
        // With its time already spent on the disk no process is started.
        let wanted = Wanted {
            path: file,
            still: true,
        };
        let found = look(&wanted, None, since, |_| panic!("a process is started"));
        assert!(matches!(found, Found::Nothing(_)));
    }
}
