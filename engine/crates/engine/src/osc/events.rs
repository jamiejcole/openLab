// SPDX-License-Identifier: GPL-3.0-or-later

//! What a remote is told as it happens once it has sent `/listen`: a GO, a cue that starts or stops, a
//! move of the playhead, and what is done to the whole show. The addresses are QLab 5's, so a remote
//! made for them needs no change.

use openlab_core::CueId;
use openlab_core::protocol::TransportAction;

/// The first part of every event's address.
const BASE: &str = "/qlab/event/workspace";

/// What happens to one cue, each told with the cue's number, name, id and type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueEvent {
    Go,
    AuditionGo,
    /// It started by anything but a GO, or was resumed.
    Start,
    /// It ended, however it did.
    Stop,
    /// The current list's playhead came to it.
    Playhead,
}

/// What is done to the whole show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WholeShow {
    PauseAll,
    ResumeAll,
    PanicAll,
    StopAll,
    HardStopAll,
    ResetAll,
}

impl WholeShow {
    /// What `action` does to the whole show, if it does.
    pub fn of(action: &TransportAction) -> Option<Self> {
        match action {
            TransportAction::PauseAll => Some(Self::PauseAll),
            TransportAction::ResumeAll => Some(Self::ResumeAll),
            TransportAction::Panic { .. } => Some(Self::PanicAll),
            TransportAction::StopAll => Some(Self::StopAll),
            TransportAction::HardStopAll => Some(Self::HardStopAll),
            TransportAction::ResetAll => Some(Self::ResetAll),
            _ => None,
        }
    }
}

/// What the control loop tells the listeners that the changes it sends do not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowEvent {
    /// A GO started this cue, among the auditions if `audition`. Its change of state comes next.
    Went {
        cue: CueId,
        audition: bool,
    },
    Whole(WholeShow),
}

/// One thing to tell the listeners. `None` for a playhead that has come to no cue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Happened {
    Cue(CueEvent, Option<CueId>),
    Whole(WholeShow),
}

/// The words of each event after `/listen/`, by its place in [`Listening`].
const CUE_EVENTS: [(CueEvent, &[&str]); 5] = [
    (CueEvent::Go, &["go"]),
    (CueEvent::AuditionGo, &["auditionGo"]),
    (CueEvent::Start, &["cue", "start"]),
    (CueEvent::Stop, &["cue", "stop"]),
    (CueEvent::Playhead, &["playhead"]),
];
const WHOLE_EVENTS: [(WholeShow, &str); 6] = [
    (WholeShow::PauseAll, "pauseAll"),
    (WholeShow::ResumeAll, "resumeAll"),
    (WholeShow::PanicAll, "panicAll"),
    (WholeShow::StopAll, "stopAll"),
    (WholeShow::HardStopAll, "hardStopAll"),
    (WholeShow::ResetAll, "resetAll"),
];
/// What a message of one argument can say of a cue.
const PARTS: [&str; 4] = ["number", "name", "uniqueID", "type"];
/// The messages an event of a cue can come as: with all of [`PARTS`], and with each alone.
const FORMS: usize = PARTS.len() + 1;

/// The messages a peer listens to, a bit each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Listening(u64);

impl Listening {
    const NONE: Self = Self(0);
    pub const ALL: Self = Self((1 << (CUE_EVENTS.len() * FORMS + WHOLE_EVENTS.len())) - 1);

    pub fn is_empty(self) -> bool {
        self == Self::NONE
    }

    /// The messages `words`, what follows `/listen` or `/ignore`, names. `None`: nothing so called.
    pub fn named(words: &[&str]) -> Option<Self> {
        if words.is_empty() {
            return Some(Self::ALL);
        }
        let cue = CUE_EVENTS.iter().find_map(|(event, name)| {
            let of_event = Self::of(Happened::Cue(*event, None));
            match words.strip_prefix(*name)? {
                [] => Some(of_event),
                [part] => {
                    let form = 1 + PARTS.iter().position(|p| p == part)?;
                    Some(Self(of_event.0 & Self::form(form).0))
                }
                _ => None,
            }
        });
        let whole = || {
            let [word] = words else { return None };
            let (event, _) = WHOLE_EVENTS.iter().find(|(_, name)| name == word)?;
            Some(Self::of(Happened::Whole(*event)))
        };
        cue.or_else(whole)
    }

    /// The messages `event` comes as.
    pub fn of(event: Happened) -> Self {
        match event {
            Happened::Cue(event, _) => {
                let at = CUE_EVENTS.iter().position(|(e, _)| *e == event);
                at.map_or(Self::NONE, |at| Self(((1 << FORMS) - 1) << (at * FORMS)))
            }
            Happened::Whole(event) => {
                let at = WHOLE_EVENTS.iter().position(|(e, _)| *e == event);
                at.map_or(Self::NONE, |at| Self(1 << (CUE_EVENTS.len() * FORMS + at)))
            }
        }
    }

    /// The messages of form `form` of every event of a cue.
    fn form(form: usize) -> Self {
        let forms = (0..CUE_EVENTS.len()).map(|at| 1 << (at * FORMS + form));
        Self(forms.fold(0, |all: u64, bit: u64| all | bit))
    }

    #[must_use]
    pub fn with(self, more: Self) -> Self {
        Self(self.0 | more.0)
    }

    #[must_use]
    pub fn without(self, less: Self) -> Self {
        Self(self.0 & !less.0)
    }

    #[must_use]
    pub fn both(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub fn count(self) -> u64 {
        u64::from(self.0.count_ones())
    }
}

/// What an event says of its cue.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub number: String,
    pub name: String,
    pub id: String,
    pub kind: String,
}

/// The messages of `event`, each with what a peer must listen to to be sent it.
pub fn messages(event: Happened, facts: &Facts) -> Vec<(Listening, rosc::OscMessage)> {
    let message = |addr: String, args: Vec<&String>| rosc::OscMessage {
        addr,
        args: (args.into_iter())
            .map(|arg| rosc::OscType::String(arg.clone()))
            .collect(),
    };
    let of_event = Listening::of(event);
    match event {
        Happened::Whole(event) => (WHOLE_EVENTS.iter())
            .filter(|(e, _)| *e == event)
            .map(|(_, name)| (of_event, message(format!("{BASE}/{name}"), Vec::new())))
            .collect(),
        Happened::Cue(event, _) => {
            let Some((_, name)) = CUE_EVENTS.iter().find(|(e, _)| *e == event) else {
                return Vec::new();
            };
            let addr = format!("{BASE}/{}", name.join("/"));
            let values = [&facts.number, &facts.name, &facts.id, &facts.kind];
            let each = (PARTS.iter().zip(values).enumerate()).map(|(at, (part, value))| {
                let wanted = of_event.both(Listening::form(at + 1));
                (wanted, message(format!("{addr}/{part}"), vec![value]))
            });
            let whole = of_event.both(Listening::form(0));
            std::iter::once((whole, message(addr.clone(), values.to_vec())))
                .chain(each)
                .collect()
        }
    }
}

/// Whether `event` is one a burst of others must not push out.
pub fn is_urgent(event: Happened) -> bool {
    match event {
        Happened::Cue(CueEvent::Go | CueEvent::AuditionGo, _) | Happened::Whole(_) => true,
        Happened::Cue(CueEvent::Start | CueEvent::Stop | CueEvent::Playhead, _) => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn each_address_names_its_own_messages() {
        let named = |words: &[&str]| Listening::named(words).unwrap();
        let all = named(&[]);
        assert_eq!(all.count(), 31);
        assert_eq!(named(&["cue", "start"]).count(), 5);
        assert_eq!(named(&["playhead", "number"]).count(), 1);
        assert_eq!(named(&["panicAll"]).count(), 1);
        for wrong in [
            &["stop"][..],
            &["cue"],
            &["cue", "go"],
            &["go", "colour"],
            &["go", "number", "x"],
            &["pauseAll", "number"],
        ] {
            assert_eq!(Listening::named(wrong), None, "{wrong:?}");
        }
        let left = all
            .without(named(&["go"]))
            .without(named(&["cue", "stop", "type"]));
        assert_eq!(left.count(), 25);
        assert_eq!(left.both(named(&["cue", "stop"])).count(), 4);
        assert_eq!(left.with(named(&["go", "name"])).count(), 26);
    }

    /// What `/listen/{words}` asks for is what comes at `{BASE}/{words}`.
    #[test]
    fn a_message_comes_at_the_address_that_was_listened_to() {
        let cues = CUE_EVENTS.iter().map(|(e, _)| Happened::Cue(*e, None));
        let events = cues.chain(WHOLE_EVENTS.iter().map(|(e, _)| Happened::Whole(*e)));
        let mut seen = Listening::NONE;
        for event in events {
            for (wanted, message) in messages(event, &Facts::default()) {
                assert_eq!(wanted.count(), 1, "{message:?}");
                let words: Vec<&str> = message.addr[BASE.len() + 1..].split('/').collect();
                assert!(!wanted.both(Listening::named(&words).unwrap()).is_empty());
                seen = seen.with(wanted);
            }
        }
        assert_eq!(seen, Listening::named(&[]).unwrap());
    }
}
