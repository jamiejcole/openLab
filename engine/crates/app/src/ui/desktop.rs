// SPDX-License-Identifier: GPL-3.0-or-later

//! Tools > Turn Desktops Black and Put Desktop Pictures Back. What the desktops had is noted on the disk, and only
//! then changed, so a crash at any moment can still be put right. Nothing is put back by itself, and the
//! show has no part in it. The system can be slow to answer, so each change is a thread's.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use eframe::egui::Context;
use openlab_adapters::desktop::{Desktop, State};
use serde::{Deserialize, Serialize};

use super::App;
use crate::applog;
use crate::strings::desktop as words;

const BLACK: u32 = 0;
/// A note is far shorter; a file past this is none of ours.
const MOST_BYTES: u64 = 4096;
/// How long the system may take before the footer says it has not answered.
const PATIENCE: f64 = 10.0;

/// What the desktops had before they were turned black.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// Pictures were shown, not a colour alone.
    pub pictures: bool,
    /// The colour under and round them.
    pub colour: u32,
}

/// What became of a change: the note there is now, and what the operator has to be told.
struct Done {
    note: Option<Note>,
    said: Option<Said>,
}

enum Said {
    NotNoted,
    NoAnswer,
    NotBlack,
    NotBack,
    /// The displays whose pictures' files are gone: all is as it was, less those files.
    Lost(Vec<Gone>),
    /// The same, and Windows shows no picture for it: the desktops are black still.
    StillBlack(Vec<Gone>),
}

/// A display whose picture's file is gone: its place among the system's, from 1, and the system's name for it.
type Gone = (usize, String);

struct Working {
    done: mpsc::Receiver<Done>,
    since: f64,
    told: bool,
}

/// The desktops of this computer. With no `system` (the default) the items are off and nothing is changed.
#[derive(Default)]
pub struct Blackout {
    system: Option<Arc<dyn Desktop>>,
    file: PathBuf,
    note: Option<Note>,
    working: Option<Working>,
}

impl Blackout {
    /// `folder`: the app's own, where the note is kept.
    pub fn new(system: Option<Arc<dyn Desktop>>, folder: &Path) -> Self {
        let file = folder.join("desktop-before-black.json");
        Self {
            note: system.as_ref().and_then(|_| read(&file)),
            system,
            file,
            working: None,
        }
    }

    pub fn can_black_out(&self) -> bool {
        self.system.is_some() && self.working.is_none()
    }

    pub fn can_restore(&self) -> bool {
        self.can_black_out() && self.note.is_some()
    }

    pub fn note(&self) -> Option<Note> {
        self.note
    }
}

impl App {
    /// Turns the desktops black, or puts back what they had (`black` false).
    pub(super) fn change_desktops(&mut self, black: bool) {
        let desktop = &self.desktop;
        let allowed = match black {
            true => desktop.can_black_out(),
            false => desktop.can_restore(),
        };
        let Some(system) = desktop.system.clone().filter(|_| allowed) else {
            return;
        };
        let (note, file) = (desktop.note, desktop.file.clone());
        let (done, hear) = mpsc::channel();
        let wake = self.wake.clone();
        let spawned = std::thread::Builder::new()
            .name("desktop".to_owned())
            .spawn(move || {
                let made = match (black, note) {
                    (true, note) => black_out(&*system, note, &file),
                    (false, Some(note)) => restore(&*system, note, &file),
                    (false, None) => return,
                };
                let _ = done.send(made);
                wake();
            });
        match spawned {
            Ok(_) => {
                self.desktop.working = Some(Working {
                    done: hear,
                    since: self.now(),
                    told: false,
                });
            }
            Err(e) => {
                applog::log(&format!("the desktops were not changed: {e}"));
                self.say_to(None, words::NO_ANSWER);
            }
        }
    }

    /// Takes in what became of the change under way, each frame.
    pub(super) fn follow_desktops(&mut self, ctx: &Context) {
        let now = self.now();
        let Some(working) = &mut self.desktop.working else {
            return;
        };
        let done = match working.done.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => {
                let left = PATIENCE - (now - working.since);
                if left > 0.0 {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(left.min(1.0)));
                } else if !working.told {
                    working.told = true;
                    self.say_to(None, words::NO_ANSWER);
                }
                return;
            }
            // The thread is gone: what it had noted is in the file.
            Err(mpsc::TryRecvError::Disconnected) => Done {
                note: read(&self.desktop.file),
                said: Some(Said::NoAnswer),
            },
        };
        self.desktop.working = None;
        self.desktop.note = done.note;
        let Some(said) = done.said else {
            return;
        };
        let text = match said {
            Said::NotNoted => words::NOT_NOTED.to_owned(),
            Said::NoAnswer => words::NO_ANSWER.to_owned(),
            Said::NotBlack => words::NOT_BLACK.to_owned(),
            Said::NotBack => words::NOT_BACK.to_owned(),
            Said::Lost(ids) => words::lost(&self.display_names(&ids)),
            Said::StillBlack(ids) => words::still_black(&self.display_names(&ids)),
        };
        self.say_to(None, &text);
    }

    /// The names of the displays as the stage host lists them, else their numbers.
    fn display_names(&self, gone: &[Gone]) -> Vec<String> {
        let known = |id: &str| {
            let mut all = self.client.docs().iter().filter(|d| !d.is_remote());
            all.find_map(|d| {
                let mut displays = d.store.displays.iter();
                displays.find(|d| d.id.eq_ignore_ascii_case(id))
            })
        };
        gone.iter()
            .map(|(at, id)| known(id).map_or_else(|| words::numbered(*at), |d| d.name.clone()))
            .collect()
    }
}

/// Black by us: no pictures and black.
fn is_black(state: &State) -> bool {
    !state.pictures && state.colour == BLACK
}

fn black_out(system: &dyn Desktop, note: Option<Note>, file: &Path) -> Done {
    let state = match system.state() {
        Ok(state) => state,
        Err(e) => return failed("the desktops could not be read", &e, note, Said::NoAnswer),
    };
    // Black already, by us or by the operator's own choice: the first note, if any, stays.
    if is_black(&state) {
        return Done { note, said: None };
    }
    // The colour is ours still, with pictures shown again: what it was is in the note.
    let colour = match note {
        Some(old) if state.colour == BLACK => old.colour,
        _ => state.colour,
    };
    let new = Note {
        pictures: state.pictures,
        colour,
    };
    if let Err(e) = keep(file, Some(new)) {
        return failed("the desktops could not be noted", &e, note, Said::NotNoted);
    }
    // The colour first: a crash between the two leaves pictures, never another colour.
    if let Err(e) = system.set_colour(BLACK) {
        // Nothing was changed, so there is nothing to put back but what the old note says.
        let kept = keep(file, note).map_or(Some(new), |()| note);
        return failed("the desktops' colour was refused", &e, kept, Said::NotBlack);
    }
    if let Err(e) = system.show_pictures(false) {
        return failed(
            "the desktops' pictures stay on",
            &e,
            Some(new),
            Said::NotBlack,
        );
    }
    Done {
        note: Some(new),
        said: None,
    }
}

fn restore(system: &dyn Desktop, note: Note, file: &Path) -> Done {
    let some = Some(note);
    let state = match system.state() {
        Ok(state) => state,
        Err(e) => return failed("the desktops could not be read", &e, some, Said::NoAnswer),
    };
    let mut said = None;
    // Another colour was chosen meanwhile: left alone, and the note is done with. The colour is one for the whole
    // computer, so no desktop is black by us any more.
    if state.colour == BLACK {
        if note.pictures {
            let shown = system.show_pictures(true);
            // Asked only now: with the pictures off the system may name none.
            let lost = lost(system);
            if !lost.is_empty() {
                applog::log(&format!("desktop pictures are gone: {lost:?}"));
            }
            if let Err(e) = shown {
                let said = match lost.is_empty() {
                    true => Said::NotBack,
                    false => Said::StillBlack(lost),
                };
                return failed("the desktops' pictures stay off", &e, some, said);
            }
            // The colour goes back all the same. Windows may show a copy of its own of a picture whose file is
            // gone, and nothing it says tells whether it does.
            if !lost.is_empty() {
                said = Some(Said::Lost(lost));
            }
        }
        if let Err(e) = system.set_colour(note.colour) {
            return failed("the desktops' colour was refused", &e, some, Said::NotBack);
        }
    }
    // One that stays in the file is found at the next start, and then seen to be of no use.
    if let Err(e) = keep(file, None) {
        applog::log(&format!("the desktops' note could not be removed: {e}"));
    }
    Done { note: None, said }
}

/// The displays whose pictures' files are gone.
fn lost(system: &dyn Desktop) -> Vec<Gone> {
    let displays = system.state().map(|s| s.displays).unwrap_or_default();
    let numbered = (1..).zip(displays);
    let lost = numbered.filter(|(_, d)| d.lost);
    lost.map(|(at, d)| (at, d.id)).collect()
}

fn failed(what: &str, error: &io::Error, note: Option<Note>, said: Said) -> Done {
    applog::log(&format!("{what}: {error}"));
    Done {
        note,
        said: Some(said),
    }
}

/// The note in the file: none when it is damaged, too long or not there.
fn read(file: &Path) -> Option<Note> {
    let mut bytes = Vec::new();
    let opened = std::fs::File::open(file).ok()?;
    opened.take(MOST_BYTES + 1).read_to_end(&mut bytes).ok()?;
    let note: Note = (bytes.len() as u64 <= MOST_BYTES)
        .then(|| serde_json::from_slice(&bytes).ok())
        .flatten()?;
    (note.colour <= 0x00FF_FFFF).then_some(note)
}

/// Stores the note, on the disk before this returns; `None` takes it away.
fn keep(file: &Path, note: Option<Note>) -> io::Result<()> {
    let Some(note) = note else {
        return match std::fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let temp = file.with_extension("tmp");
    let mut out = std::fs::File::create(&temp)?;
    out.write_all(&serde_json::to_vec(&note)?)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&temp, file)
}
