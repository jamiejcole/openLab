// SPDX-License-Identifier: GPL-3.0-or-later

//! Files and folders dropped on a list or a cart: read off the drawing thread
//! ([`crate::folder_drop`]) and made into cues at the place they were dropped, wherever that is by
//! then. The list stays usable meanwhile, and nothing waits for a disk that does not answer: past
//! a wait the names alone decide, and a late answer is let go.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use eframe::egui::Context;
use openlab_core::{CartPosition, CueContainer, CueId, CueListId, Position};

use super::App;
use crate::client::DocKey;
use crate::folder_drop::{Before, Dropped, MAX_DROPPED, News, Reader};
use crate::rows::Selection;
use crate::store::Store;
use crate::{applog, cues, strings};

/// How long the look for folders may take when every name dropped is one of a file openLab plays.
const LOOK_WAIT: f64 = 4.0;
/// How long folders, or what may be one by its name, may take to read: longer than their own limit,
/// which ends a slow disk's, and than a sleeping disk takes to wake.
const FOLDER_WAIT: f64 = 30.0;
/// A folder that takes longer than this to read is said to be read.
const SAY_AFTER: f64 = 1.0;

/// Where a drop goes. The list can change before it is read: the cue it lands before is known.
struct Place {
    list: CueListId,
    parent: Option<CueId>,
    before: Option<CueId>,
    tile: Option<CartPosition>,
}

impl Place {
    fn at(store: &Store, at: Position, tile: Option<CartPosition>) -> Self {
        let kids = store.index().kids(container(at.list, at.parent));
        Self {
            list: at.list,
            parent: at.parent,
            before: kids.get(at.index).copied(),
            tile,
        }
    }

    /// Where that is now; the end of its list or group when the cue it was before has gone from
    /// there, `None` when the list or group itself has.
    fn now(&self, store: &Store) -> Option<Position> {
        store.list(self.list)?;
        if let Some(group) = self.parent
            && store.index().list_of(group) != Some(self.list)
        {
            return None;
        }
        let kids = store.index().kids(container(self.list, self.parent));
        let before = |id| kids.iter().position(|k| *k == id);
        Some(Position {
            list: self.list,
            parent: self.parent,
            index: self.before.and_then(before).unwrap_or(kids.len()),
        })
    }
}

fn container(list: CueListId, parent: Option<CueId>) -> CueContainer {
    parent.map_or(CueContainer::List(list), CueContainer::Group)
}

fn playable(files: &[PathBuf]) -> Vec<PathBuf> {
    let plays = files.iter().filter(|f| cues::file_kind(f).is_some());
    plays.cloned().collect()
}

/// A drop being read.
pub(super) struct Reading {
    key: DocKey,
    /// The list window it was dropped on; the workspace window with none.
    window: Option<u64>,
    place: Place,
    /// What was selected at the drop: the new cues are selected only while that still is
    /// (`Awaited::arrived`).
    selection: Selection,
    /// The files openLab plays by their names, should the disk not answer.
    names: Vec<PathBuf>,
    news: Receiver<News>,
    stop: Arc<AtomicBool>,
    since: f64,
    /// A name dropped is not one openLab plays, or is a folder's: the folders' longer wait.
    long: bool,
    folders: bool,
    /// The footer says that it is being read.
    said: bool,
}

/// How far the reading of a drop has come.
enum Step {
    /// Look again in so many seconds at the latest.
    Wait(f64),
    Read(Dropped),
    /// The disk has not answered, or the thread ended with nothing to say, which it never should.
    Unanswered,
}

impl Reading {
    fn step(&mut self, now: f64) -> Step {
        loop {
            match self.news.try_recv() {
                Ok(News::Folders(loose)) => {
                    self.names = playable(&loose);
                    self.since = now;
                    self.long = true;
                    self.folders = true;
                }
                Ok(News::Read(dropped)) => return Step::Read(dropped),
                Err(TryRecvError::Disconnected) => return Step::Unanswered,
                Err(TryRecvError::Empty) => break,
            }
        }
        let wait = if self.long { FOLDER_WAIT } else { LOOK_WAIT };
        let left = self.since + wait - now;
        if left <= 0.0 {
            Step::Unanswered
        } else if self.long && !self.said {
            Step::Wait(left.min(self.since + SAY_AFTER - now))
        } else {
            Step::Wait(left)
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl App {
    /// Files and folders dropped on the list a window shows.
    pub(super) fn files(&mut self, key: DocKey, files: &[PathBuf]) {
        let (shows, media): (Vec<_>, Vec<_>) = files.iter().cloned().partition(|f| {
            f.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(super::files::EXTENSION))
        });
        for show in shows {
            self.open(show, None);
        }
        if media.is_empty() || self.refuses_dropped(key) || self.locked(key) {
            return;
        }
        let place = self.with(key, |doc, window| {
            let store = &doc.store;
            let selection = window.selection.clone();
            let from = window.acting_in;
            if !store.list(window.list).is_some_and(|l| l.is_cart()) {
                let selected = window.selected(doc);
                let at = cues::insertion(store, window.list, &selected);
                return Some(Ok((Place::at(store, at, None), selection, from)));
            }
            // In a cart the files go on the tile they were dropped on, else the empty tile
            // chosen, else the first free one; a tile that holds a cue takes nothing.
            let tile = match window.tile_under {
                Some(at) if cues::cart_cue(store, window.list, at).is_some() => {
                    return Some(Err(strings::TILE_TAKEN));
                }
                Some(at) => Some(at),
                None => window.chosen_tile,
            };
            let end = cues::end_of(store, window.list);
            Some(Ok((Place::at(store, end, tile), selection, from)))
        });
        let (place, selection, window) = match place {
            Some(Ok(place)) => place,
            Some(Err(why)) => return self.say(key, why),
            None => return,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let news = self.drop_reader.start(media.clone(), Arc::clone(&stop));
        let names = playable(&media);
        let reading = Reading {
            key,
            window,
            place,
            selection,
            long: names.len() < media.len(),
            names,
            // With none, its names are taken at once.
            news: news.unwrap_or_else(|| std::sync::mpsc::channel().1),
            stop,
            since: self.now(),
            folders: false,
            said: false,
        };
        self.drops.push(reading);
    }

    /// Whether dropped files are still being read.
    pub fn is_reading_drops(&self) -> bool {
        !self.drops.is_empty()
    }

    /// Holds what reads the drops, as a disk that does not answer does (a test).
    pub fn set_before_drops(&mut self, before: Before) {
        self.drop_reader = Reader::with(before, self.wake.clone());
    }

    /// Makes cues of the drops that have been read, and of those waited for long enough.
    pub(super) fn take_drops(&mut self, ctx: &Context) {
        let now = self.now();
        let busy = !self.drops.is_empty() && self.is_operator_busy(ctx);
        for mut drop in std::mem::take(&mut self.drops) {
            // Its workspace was closed.
            if self.client.doc(drop.key).is_none() {
                continue;
            }
            match drop.step(now) {
                Step::Wait(left) => {
                    if left <= 0.0 {
                        drop.said = true;
                        self.say(drop.key, strings::READING_FOLDER);
                    }
                    let again = Duration::try_from_secs_f64(left).unwrap_or(Duration::ZERO);
                    ctx.request_repaint_after(again);
                    self.drops.push(drop);
                }
                Step::Read(dropped) => self.add_dropped(&drop, &dropped, false, busy),
                Step::Unanswered => {
                    applog::log("a disk did not answer for a drop: its names were taken");
                    let dropped = Dropped::by_names(&drop.names, MAX_DROPPED);
                    self.add_dropped(&drop, &dropped, drop.long, busy);
                }
            }
        }
    }

    /// Makes the cues of a drop at its place and says what was left out. `unanswered`: what may be a
    /// folder was, as its disk did not answer. `busy`: the operator types or the like, so the cues
    /// will not be chosen.
    fn add_dropped(&mut self, drop: &Reading, dropped: &Dropped, unanswered: bool, busy: bool) {
        let key = drop.key;
        if self.locked(key) {
            return;
        }
        if let Some(id) = drop.window {
            self.trade_list_window(key, id);
        }
        let added = self.with(key, |doc, window| {
            let store = &doc.store;
            let place = &drop.place;
            let Some(at) = place.now(store) else {
                return Some(Err(strings::DROP_PLACE_GONE));
            };
            if (place.tile).is_some_and(|tile| cues::cart_cue(store, place.list, tile).is_some()) {
                return Some(Err(strings::TILE_TAKEN));
            }
            if dropped.files.is_empty() {
                return Some(Err(match drop.folders {
                    _ if unanswered => strings::DROP_UNANSWERED,
                    true if dropped.cut => strings::FOLDER_CUT,
                    true => strings::NOTHING_IN_FOLDER,
                    false => strings::NOT_MEDIA,
                }));
            }
            let added = cues::add_files(store, &dropped.files, at, place.tile);
            if let Ok(added) = &added {
                window.awaited.dropped = Some((added.cues.clone(), drop.selection.clone()));
            }
            Some(added)
        });
        if let Some(id) = drop.window {
            self.trade_list_window(key, id);
        }
        match added {
            Some(Ok(added)) => {
                let made = added.cues.len();
                self.edit(key, added.command, None);
                let mut said = Vec::new();
                let left_out = dropped.left_out + added.unreadable;
                if left_out > 0 {
                    said.push(strings::left_out(left_out));
                }
                let over = dropped.over + added.over;
                if over > 0 {
                    said.push(strings::dropped_over(over, made));
                }
                if unanswered {
                    said.push(strings::DROP_UNANSWERED.to_owned());
                } else if dropped.cut {
                    said.push(strings::FOLDER_CUT.to_owned());
                }
                // The footer still says that the folder is being read, or nothing else shows that
                // its cues came.
                if said.is_empty() && (drop.said || drop.folders && busy) {
                    said.push(strings::folder_read(made));
                }
                if !said.is_empty() {
                    self.say(key, said.join(" "));
                }
            }
            Some(Err(why)) => self.say(key, why),
            None => {}
        }
    }
}
