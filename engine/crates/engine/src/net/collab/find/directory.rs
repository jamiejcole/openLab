// SPDX-License-Identifier: GPL-3.0-or-later

//! What this computer announces and what it has heard, with time and messages passed in. Pure:
//! no sockets, no clock, no threads.
//!
//! Everything heard is bounded, in number for all and for each address, and in how long it
//! holds; a stranger's announcement never takes the place of a known computer's.

use std::net::Ipv4Addr;
use std::time::Duration;

use openlab_core::protocol::PROTOCOL_VERSION;
use openlab_core::{COLLAB_PORT, CollabKey, FindState, FoundShow, ShowTag};

use super::Sharing;
use super::packet::{Packet, Said};
use super::tag::{is_of, tag_of};

/// Said of how long an announcement holds; by RFC 6762 (10) for records like these.
const LIFE: Duration = Duration::from_secs(120);
/// An entry not heard of again for this long goes: ten questions left unanswered. What the
/// announcement itself says counts only when it is less.
const FORGET_AFTER: Duration = Duration::from_secs(30);
/// What does not answer for this long after the user had it looked again goes: the questions of
/// that look, one or two of which may be lost.
const CHECKED_AFTER: Duration = Duration::from_secs(4);
/// Between the questions while the window is open, the first few and then all others.
const ASK_AFTER: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(3),
];
/// The search ends when the window has not asked for this long.
const LEASE: Duration = Duration::from_secs(5);
/// With no answer for this long the user is told where to look.
const QUIET_AFTER: Duration = Duration::from_secs(5);
/// Between two answers, however many ask: each goes to everybody (RFC 6762, 6).
const SAY_APART: Duration = Duration::from_secs(1);
/// Announcements kept, in all and from one address (an engine has at most 8 shows open).
pub const MAX_HEARD: usize = 128;
const MAX_HEARD_FROM_ONE: usize = 16;

/// An address of this computer, and the network it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub address: Ipv4Addr,
    pub mask: Ipv4Addr,
}

impl Local {
    fn reaches(self, other: Ipv4Addr) -> bool {
        let net = |address: Ipv4Addr| u32::from(address) & u32::from(self.mask);
        net(self.address) == net(other)
    }
}

/// What is to be sent now, on every network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Say {
    Ask,
    Show(Said),
}

struct Looking {
    since: Duration,
    until: Duration,
    asked: usize,
    ask_at: Duration,
}

struct Heard {
    said: Said,
    from: Ipv4Addr,
    until: Duration,
    known: bool,
}

#[derive(Default)]
pub struct Directory {
    sharing: Option<Sharing>,
    /// This computer's key, once it has shared a show: its own shows are not listed.
    own: Option<CollabKey>,
    /// Shows not shared any more, still to be taken back.
    going: Vec<Said>,
    say_at: Option<Duration>,
    /// Once more after that: the first may be lost.
    say_again: bool,
    said_at: Option<Duration>,
    looking: Option<Looking>,
    /// The computers joined before.
    known: Vec<CollabKey>,
    heard: Vec<Heard>,
    locals: Vec<Local>,
}

impl Directory {
    pub fn share(&mut self, sharing: Option<Sharing>, now: Duration) {
        if self.sharing == sharing {
            return;
        }
        let before = self.shows();
        self.sharing = sharing;
        let after = self.shows();
        let gone = before
            .into_iter()
            .filter(|b| !after.iter().any(|a| a.tag == b.tag));
        self.going.extend(gone.map(|said| Said {
            life: Duration::ZERO,
            ..said
        }));
        self.going.retain(|g| !after.iter().any(|a| a.tag == g.tag));
        if let Some(sharing) = &self.sharing {
            self.own = Some(sharing.key.clone());
        }
        self.say_anew(now);
    }

    /// The connect window is open. `known`: the computers joined before.
    pub fn look(&mut self, known: &[CollabKey], now: Duration) {
        if self.known != known {
            self.known = known.to_vec();
            for heard in &mut self.heard {
                heard.known = is_known(&self.known, &heard.said.tag);
            }
        }
        match &mut self.looking {
            Some(looking) => looking.until = now + LEASE,
            None => self.looking = Some(Looking::from(now)),
        }
    }

    /// The user wants to know now: asked anew at once, as when the window opened, and what is gone
    /// goes soon.
    pub fn look_again(&mut self, now: Duration) {
        let Some(looking) = &mut self.looking else {
            return;
        };
        looking.since = now;
        looking.asked = 0;
        looking.ask_at = now;
        for heard in &mut self.heard {
            heard.until = heard.until.min(now + CHECKED_AFTER);
        }
    }

    /// The addresses this computer has now. The others' that cannot be reached from them go.
    pub fn network(&mut self, locals: &[Local], now: Duration) {
        if self.locals == locals {
            return;
        }
        self.locals = locals.to_vec();
        self.heard
            .retain(|h| locals.iter().any(|l| l.reaches(h.from)));
        if let Some(looking) = &mut self.looking {
            let until = looking.until;
            *looking = Looking {
                until,
                ..Looking::from(now)
            };
        }
        self.say_anew(now);
    }

    /// Whether there is anything to send or to listen for.
    pub fn is_busy(&self) -> bool {
        self.sharing.is_some() || self.looking.is_some() || !self.going.is_empty()
    }

    /// What is to be sent by now; what has run out is dropped.
    pub fn due(&mut self, now: Duration) -> Vec<Say> {
        let mut say: Vec<Say> = self.going.drain(..).map(Say::Show).collect();
        self.heard.retain(|h| h.until > now);
        if self.looking.as_ref().is_some_and(|l| l.until <= now) {
            self.looking = None;
            self.heard.clear();
        }
        if let Some(looking) = &mut self.looking
            && looking.ask_at <= now
        {
            let after = ASK_AFTER.get(looking.asked).or(ASK_AFTER.last());
            looking.ask_at = now + after.copied().unwrap_or(LEASE);
            looking.asked += 1;
            say.push(Say::Ask);
        }
        if self.say_at.is_some_and(|at| at <= now) {
            say.extend(self.shows().into_iter().map(Say::Show));
            self.said_at = Some(now);
            self.say_at = std::mem::take(&mut self.say_again).then_some(now + SAY_APART);
        }
        say
    }

    /// Takes in a message that came from `from`.
    pub fn take(&mut self, packet: Packet, from: Ipv4Addr, now: Duration) {
        // From another network it is no neighbour's (RFC 6762, 11).
        if !self.locals.iter().any(|l| l.reaches(from)) {
            return;
        }
        match packet {
            Packet::Asks if self.sharing.is_some() => {
                let at = self.said_at.map_or(now, |said| now.max(said + SAY_APART));
                self.say_at = Some(self.say_at.map_or(at, |before| before.min(at)));
            }
            Packet::Says(said) if self.looking.is_some() => self.hear(said, from, now),
            _ => {}
        }
    }

    fn hear(&mut self, said: Said, from: Ipv4Addr, now: Duration) {
        let until = now + said.life.min(FORGET_AFTER);
        let place = (self.heard.iter()).position(|h| h.from == from && h.said.tag == said.tag);
        if let Some(at) = place {
            if said.life.is_zero() {
                self.heard.remove(at);
            } else if let Some(heard) = self.heard.get_mut(at) {
                heard.until = until;
                heard.said = said;
            }
            return;
        }
        let from_there = self.heard.iter().filter(|h| h.from == from).count();
        let ours = |own| is_of(&said.tag, own);
        if said.life.is_zero()
            || from_there >= MAX_HEARD_FROM_ONE
            || self.own.as_ref().is_some_and(ours)
        {
            return;
        }
        let known = is_known(&self.known, &said.tag);
        if self.heard.len() >= MAX_HEARD {
            let stranger = self.heard.iter().rposition(|h| !h.known);
            let Some(stranger) = stranger.filter(|_| known) else {
                return;
            };
            self.heard.remove(stranger);
        }
        self.heard.push(Heard {
            said,
            from,
            until,
            known,
        });
    }

    /// What the window is shown.
    pub fn found(&self, now: Duration) -> (Vec<FoundShow>, FindState) {
        // One for each address a show is heard from, though a computer on two networks has two then:
        // anybody can repeat a tag, name and all, and must not take the place of the genuine one.
        let mut shows: Vec<FoundShow> = self.heard.iter().map(shown).collect();
        let reads = |s: &FoundShow| {
            let name = s.name.to_lowercase();
            (name, s.name.clone(), s.computer.clone(), s.address.clone())
        };
        shows.sort_by_cached_key(|s| (reads(s), s.tag.clone()));
        let names: Vec<_> = shows.iter().map(reads).collect();
        for (at, show) in shows.iter_mut().enumerate() {
            let this = names.get(at);
            let before = (names.iter().take(at))
                .filter(|name| Some(*name) == this)
                .count();
            if before > 0 {
                show.name = format!("{} ({})", show.name, before + 1);
            }
        }
        let quiet = |l: &Looking| now.saturating_sub(l.since) >= QUIET_AFTER;
        let state = if !shows.is_empty() {
            FindState::Looking
        } else if self.locals.is_empty() {
            FindState::NoNetwork
        } else if self.looking.as_ref().is_some_and(quiet) {
            FindState::NothingFound
        } else {
            FindState::Looking
        };
        (shows, state)
    }

    /// Announcements held.
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.heard.len()
    }

    fn say_anew(&mut self, now: Duration) {
        self.say_at = self.sharing.is_some().then_some(now);
        self.say_again = self.sharing.is_some();
    }

    fn shows(&self) -> Vec<Said> {
        let Some(sharing) = &self.sharing else {
            return Vec::new();
        };
        let shows = sharing.shows.iter().map(|show| Said {
            tag: tag_of(&sharing.key, show.workspace_id),
            name: show.name.clone(),
            computer: sharing.computer.clone(),
            port: sharing.port,
            protocol: PROTOCOL_VERSION,
            life: LIFE,
        });
        shows.collect()
    }
}

impl Looking {
    fn from(now: Duration) -> Self {
        Self {
            since: now,
            until: now + LEASE,
            asked: 0,
            ask_at: now,
        }
    }
}

fn is_known(known: &[CollabKey], tag: &ShowTag) -> bool {
    known.iter().any(|key| is_of(tag, key))
}

fn shown(heard: &Heard) -> FoundShow {
    let said = &heard.said;
    FoundShow {
        tag: said.tag.clone(),
        name: said.name.clone(),
        computer: said.computer.clone(),
        address: match said.port {
            COLLAB_PORT => heard.from.to_string(),
            port => format!("{}:{port}", heard.from),
        },
        known: heard.known,
        other_version: said.protocol != PROTOCOL_VERSION,
    }
}
