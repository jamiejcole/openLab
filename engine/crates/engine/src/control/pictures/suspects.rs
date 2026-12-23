// SPDX-License-Identifier: GPL-3.0-or-later

//! The files and texts that were open when a stage host crashed: one count for each, whoever
//! opened it (a cue of the show, one standing by, an audition on either stage host), so a file
//! that brings a stage host down does it as often in all as it may from one cue.
//!
//! One rule for whose crash it is, on either stage host (`Engine::suspect_auditions`): with an
//! audition's decoder running, or its blend mode or effects shown, it is the auditioned files'. It
//! counts for auditions always, and for the show only if nothing of the show's there may be why, by
//! a decoder or by effects, nor any audition's effects: a cue of the show is never kept from playing
//! by a crash that something else may have caused. The show's own count, and its effects, are left
//! as they were: what the show has at fault comes again once the auditions have ended.

use std::sync::Arc;

use super::{PictureReady, SUSPECT_WINDOW_S, same_file, seconds_to_samples};
use openlab_core::SampleTime;

/// The most kept: past it the one whose last crash is the oldest is forgotten.
const MAX_SUSPECTS: usize = 256;

/// What a picture opens: its key (`primes::prime_key`) and the probe of its file (a Text cue has
/// none), as a file replaced under the same name is another.
pub(in crate::control) type Opens = (String, Option<Arc<PictureReady>>);

/// Whether two pictures open the same.
pub(super) fn same_opens(a: &Opens, b: &Opens) -> bool {
    a.0 == b.0 && same_file(a.1.as_ref(), b.1.as_ref())
}

/// Crashes counted together.
#[derive(Clone, Copy, Default)]
struct Tally {
    crashes: u32,
    since: SampleTime,
    last: SampleTime,
}

impl Tally {
    /// One more, `now`; `true` if it is the first (the ones before are too long ago).
    fn add(&mut self, now: SampleTime, window: SampleTime) -> bool {
        let first = self.crashes == 0 || now.saturating_sub(self.since) >= window;
        if first {
            (self.crashes, self.since) = (0, now);
        }
        self.crashes = self.crashes.saturating_add(1);
        self.last = now;
        first
    }
}

struct Suspect {
    opens: Opens,
    /// Every crash with it open.
    all: Tally,
    /// Those that count for the show.
    show: Tally,
    /// A cue or an audition played it at one of them; else it was only opened ahead.
    played: bool,
    /// It was found to be why: no cue plays it until the window since the last is over.
    barred: bool,
}

#[derive(Default)]
pub(in crate::control) struct Suspects(Vec<Suspect>);

impl Suspects {
    /// How far apart two crashes may be to count together, and how long a bar holds.
    fn window(rate: std::num::NonZeroU32) -> SampleTime {
        seconds_to_samples(SUSPECT_WINDOW_S, rate)
    }

    fn find(&self, opens: &Opens) -> Option<&Suspect> {
        self.0.iter().find(|s| same_opens(&s.opens, opens))
    }

    fn find_mut(&mut self, opens: &Opens) -> Option<&mut Suspect> {
        self.0.iter_mut().find(|s| same_opens(&s.opens, opens))
    }

    /// Counts a crash against each of `opens`, `played` or opening ahead (one counted longer ago
    /// than the window starts again), for auditions, and `for_show` too: those at their second or
    /// a later one for the show, each once.
    pub(super) fn count(
        &mut self,
        opens: impl IntoIterator<Item = (Opens, bool)>,
        for_show: bool,
        now: SampleTime,
        rate: std::num::NonZeroU32,
    ) -> Vec<Opens> {
        let window = Self::window(rate);
        let mut now_open: Vec<(Opens, bool)> = Vec::new();
        for (o, played) in opens {
            match now_open.iter_mut().find(|(n, _)| same_opens(n, &o)) {
                Some((_, p)) => *p |= played,
                None => now_open.push((o, played)),
            }
        }
        let mut repeat = Vec::new();
        for (opens, played) in now_open {
            let Some(s) = self.entry(&opens) else {
                continue;
            };
            if s.all.add(now, window) {
                s.played = false;
            }
            s.played |= played;
            if for_show {
                if s.show.add(now, window) {
                    s.barred = false;
                }
                if s.show.crashes >= 2 {
                    repeat.push(opens);
                }
            }
        }
        repeat
    }

    /// The count of `opens`, begun if there is none.
    fn entry(&mut self, opens: &Opens) -> Option<&mut Suspect> {
        if self.find(opens).is_none() {
            if self.0.len() >= MAX_SUSPECTS
                && let Some(oldest) =
                    (0..self.0.len()).min_by_key(|i| self.0.get(*i).map(|s| s.all.last))
            {
                self.0.swap_remove(oldest);
            }
            self.0.push(Suspect {
                opens: opens.clone(),
                all: Tally::default(),
                show: Tally::default(),
                played: false,
                barred: false,
            });
        }
        self.find_mut(opens)
    }

    /// `opens` is why a stage host crashed `now`.
    pub(super) fn bar(&mut self, opens: &Opens, now: SampleTime) {
        if let Some(s) = self.find_mut(opens) {
            (s.barred, s.all.last, s.show.last) = (true, now, now);
        }
    }

    /// When the crashes counted against `opens` for the show began.
    pub(super) fn since(&self, opens: &Opens) -> Option<SampleTime> {
        self.find(opens).map(|s| s.show.since)
    }

    /// It opened ahead without a crash: counted no more, unless one came as it played.
    pub(super) fn opened_ahead(&mut self, opens: &Opens) {
        if !self.find(opens).is_some_and(|s| s.played) {
            self.forget(opens);
        }
    }

    /// It is not counted any more, unless it is barred.
    pub(super) fn forget(&mut self, opens: &Opens) {
        self.0.retain(|s| s.barred || !same_opens(&s.opens, opens));
    }

    /// Whether `opens` is not to be played now: it is barred, or, for an `audition`, it was open at
    /// two crashes, whatever else was (only the show tries such ones alone).
    pub(super) fn refuses(
        &self,
        opens: &Opens,
        audition: bool,
        now: SampleTime,
        rate: std::num::NonZeroU32,
    ) -> bool {
        let recent = |t: &Tally| now.saturating_sub(t.last) < Self::window(rate);
        self.find(opens).is_some_and(|s| {
            (s.barred && recent(&s.show)) || (audition && s.all.crashes >= 2 && recent(&s.all))
        })
    }
}
