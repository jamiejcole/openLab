// SPDX-License-Identifier: GPL-3.0-or-later

//! A movie's picture and sound are opened apart, each by the file's path: the picture by the
//! stage host, the sound by a disk worker. Another file put there between the two opens gives a
//! picture of one and a sound of the other. Each says which file it opened, so nothing is read
//! here to tell: a pair of two files is let go, and its file is probed and opened again, as when
//! the media watch finds it changed.
//!
//! No start waits to know. One whose sound is still to be opened starts at once, and that sound
//! must then find the picture's file: any other it refuses unheard, and the run starts again,
//! both of the new file, from where it last did. A file replaced so `MIXED_TRIES` times within
//! `MIXED_WINDOW_S` (a volume that numbers one file differently each time) plays as it is, with
//! a warning.

use std::num::NonZeroU32;

use openlab_core::protocol::LogLevel;
use openlab_core::{Action, CueId, CueKind, Input, SampleTime, seconds_to_samples};

use super::super::voices::Effects;
use super::{DocCx, Held, Start, ToStage};

const MIXED_TRIES: u32 = 3;
const MIXED_WINDOW_S: f64 = 60.0;

impl DocCx<'_> {
    /// Whether picture `id`, not started yet, and its sound are open and of two files.
    pub(super) fn mixed(&mut self, id: u64) -> bool {
        let Some(l) = self.eng.pictures.live.get(&id) else {
            return false;
        };
        let (cue, run, top) = (l.cue, l.run, l.wait.as_ref().is_some_and(|w| w.from == 0));
        let Some(shows) = l.shows.filter(|_| l.opened) else {
            return false;
        };
        let hears = match self.doc.voices.loaded_file(run) {
            Some((file, _)) => Some(file),
            None if top => self.primed_sound_file(cue),
            None => None,
        };
        hears.is_some_and(|hears| hears != shows)
    }

    /// Picture `id` has just started: its sound, if it is still to be opened, must find the
    /// picture's file. One opened since the start was decided and of another is let go here,
    /// before the mixer is told of it.
    pub(super) fn hold_to_one_file(&mut self, id: u64, fx: &mut Effects) {
        let Some((cue, run, shows)) = (self.eng.pictures.live.get(&id))
            .and_then(|l| Some((l.cue, l.run, l.shows.filter(|_| l.opened)?)))
        else {
            return;
        };
        let (now, rate) = (self.now(), self.eng.rate);
        // Let be when it has been parted too often: no sound is refused then.
        let parts = self
            .movie_key(cue)
            .is_some_and(|key| self.eng.pictures.parted(&key, now, rate) < MIXED_TRIES);
        if parts && !self.doc.voices.must_read(run, shows) {
            self.open_again(id, fx);
        }
    }

    /// Lets go of picture `id` and its sound, which are of two files: the run waits for its file
    /// to be probed again, then goes on with both opened anew, from where it last started (or
    /// holds, paused or loaded). `false` if they were taken apart too often: they stay.
    pub(super) fn open_again(&mut self, id: u64, fx: &mut Effects) -> bool {
        let rate = self.eng.rate;
        let Some(l) = self.eng.pictures.live.get(&id) else {
            return false;
        };
        let (cue, run) = (l.cue, l.run);
        // It lies where it did among the others.
        let place = l.wait.as_ref().map(|w| w.place).or(l.place);
        // A start: its sample and how far into the action it began then, what it was late by
        // before counted.
        let (start, offset, group) = match (&l.wait, l.motion) {
            (Some(w), _) if w.paused => (None, w.offset, None),
            (Some(w), _) => {
                let ran = w.offset.saturating_sub(w.from);
                (Some((w.at.saturating_sub(ran), w.from)), w.from, w.group)
            }
            (None, Some((Some(at), into))) => {
                let into = seconds_to_samples(into, rate);
                let late = l.plan.as_ref().map_or(0, |p| p.late);
                let late = u64::try_from(late).unwrap_or(0);
                (Some((at.saturating_sub(late), into)), into, None)
            }
            (None, Some((None, into))) => (None, seconds_to_samples(into, rate), None),
            (None, None) => {
                let loaded = self.doc.voices.loaded_file(run).map_or(0, |(_, from)| from);
                (None, loaded, None)
            }
        };
        let begun = l.wait.is_some() || l.motion.is_some();
        let start = start.map(|(at, offset)| {
            let place = place.unwrap_or_else(|| self.eng.pictures.place(at));
            Start { at, offset, place }
        });
        if !self.replaced_between(cue) {
            return false;
        }
        self.eng.drop_live(id);
        self.eng.picture(ToStage::Unload { picture: id });
        self.sound_action(&Action::UnloadVoice { cue, run }, fx);
        self.eng.pictures.held.push(Held {
            doc: self.doc.id,
            cue,
            run,
            offset,
            start,
            place,
            since: None,
            paused: begun && start.is_none(),
            group,
        });
        if begun {
            // The length told is the old file's, by this very start perhaps: the cue must not end by
            // it while it waits.
            fx.picture_says(Input::ActionLengthUnknown { cue, run });
            self.hold_start(cue, run, fx);
        }
        true
    }

    /// Each tick: what stands by of two files is let go (opened ahead again once its file is
    /// probed), and so is what is loaded or waits with them, and a run whose sound refused its
    /// file.
    pub(in crate::control) fn part_mixed_pairs(&mut self, fx: &mut Effects) {
        let doc = self.doc.id;
        for (cue, shows) in self.eng.primed_files(doc) {
            if (self.primed_sound_file(cue)).is_some_and(|hears| hears != shows) {
                self.replaced_between(cue);
            }
        }
        let (mut begun, mut started) = (Vec::new(), Vec::new());
        for (id, l) in (self.eng.pictures.live.iter()).filter(|(_, l)| l.doc == doc) {
            match (&l.wait, l.motion) {
                (None, Some(_)) => started.push((*id, l.cue, l.run, l.ends.is_some())),
                _ => begun.push(*id),
            }
        }
        for id in begun {
            if self.mixed(id) {
                self.open_again(id, fx);
            }
        }
        for (id, cue, run, stopping) in started {
            if !self.doc.voices.file_refused(run) {
                continue;
            }
            // A stopping one goes with its picture alone.
            if stopping {
                self.sound_action(&Action::UnloadVoice { cue, run }, fx);
            } else {
                self.open_again(id, fx);
            }
        }
    }

    /// The file Video cue `cue` names.
    fn movie_key(&self, cue: CueId) -> Option<String> {
        match self.cue(cue).map(|c| &c.kind) {
            Some(CueKind::Video { media: Some(m), .. }) => Some(m.as_str().to_owned()),
            _ => None,
        }
    }

    /// `cue`'s file was replaced between the opens of its picture and its sound: what is open
    /// ahead of it goes and it is probed again. `false` (nothing done) if that happened too
    /// often to go on.
    fn replaced_between(&mut self, cue: CueId) -> bool {
        let Some(key) = self.movie_key(cue) else {
            return false;
        };
        // Another cue of the same file found this replacement already: it counts once.
        let known = self.doc.media.picture_changing(&key);
        if !known {
            let now = self.now();
            let times = self.eng.pictures.mixed_again(&key, now, self.eng.rate);
            if times > MIXED_TRIES {
                if times == MIXED_TRIES + 1 {
                    self.log(
                        LogLevel::Warn,
                        "a movie's picture and sound were opened from two files again and again: \
                         they play as they are"
                            .to_owned(),
                    );
                }
                return false;
            }
        }
        self.eng.let_go_primes_of(self.doc.id, cue);
        self.doc.voices.drop_prime(cue);
        self.doc.primes_dirty = true;
        if !known {
            self.doc.media.replaced(&key);
            self.log(
                LogLevel::Info,
                "a movie was replaced while its cue was being opened: it is opened again"
                    .to_owned(),
            );
        }
        true
    }
}

impl super::Pictures {
    /// How many pairs of two files were opened of `key` within the window.
    fn parted(&self, key: &str, now: SampleTime, rate: NonZeroU32) -> u32 {
        let window = seconds_to_samples(MIXED_WINDOW_S, rate);
        (self.mixed.get(key))
            .filter(|(_, since)| now.saturating_sub(*since) < window)
            .map_or(0, |(count, _)| *count)
    }

    /// Counts a pair of two files opened of `key`: how many within the window.
    fn mixed_again(&mut self, key: &str, now: SampleTime, rate: NonZeroU32) -> u32 {
        let window = seconds_to_samples(MIXED_WINDOW_S, rate);
        self.mixed
            .retain(|_, (_, since)| now.saturating_sub(*since) < window);
        let (count, _) = self.mixed.entry(key.to_owned()).or_insert((0, now));
        *count = count.saturating_add(1);
        *count
    }
}

#[cfg(test)]
mod tests {
    use super::super::Pictures;
    use super::*;

    /// A volume that numbers one file differently each time never keeps its cue from playing.
    #[test]
    fn a_file_parted_again_and_again_is_let_be_until_the_window_is_over() {
        let rate = NonZeroU32::new(1000).unwrap();
        let mut p = Pictures::default();
        for n in 1..=MIXED_TRIES + 1 {
            assert_eq!(p.mixed_again("a.mov", u64::from(n), rate), n);
        }
        assert_eq!(p.parted("a.mov", 10, rate), MIXED_TRIES + 1);
        assert_eq!(p.mixed_again("b.mov", 10, rate), 1, "counted by file");
        let over = seconds_to_samples(MIXED_WINDOW_S, rate) + 1;
        assert_eq!(p.parted("a.mov", over, rate), 0);
        assert_eq!(p.mixed_again("a.mov", over, rate), 1, "counted afresh");
    }
}
