// SPDX-License-Identifier: GPL-3.0-or-later

//! The two messages of multicast DNS service discovery (RFC 6762 and 6763) that finding shows
//! takes: "who shares shows?" and "this one is shared here". Of what others send only as much is
//! read as says that; every length and count is bounded, and nothing is kept of the rest.

use std::net::Ipv4Addr;
use std::time::Duration;

use openlab_core::{MAX_COMPUTER_NAME_BYTES, ShowTag};

use super::super::wire::fit;

/// The service, as other software finds it too. The macOS app's `Info.plist` names it.
const SERVICE: [&str; 3] = ["_openlab-show", "_tcp", "local"];
/// Longest message there may be (RFC 6762, 17).
pub const MAX_PACKET_BYTES: usize = 9000;
/// Of what a show is called, bytes. A text of a record holds 255 with its key.
const MAX_SHOW_NAME_BYTES: usize = 200;
/// Read of one message: questions and records.
const MAX_ENTRIES: usize = 32;
/// Read of a record's texts.
const MAX_TEXTS: usize = 16;
/// Longest name there may be, bytes.
const MAX_NAME_BYTES: usize = 255;

const A: u16 = 1;
const PTR: u16 = 12;
const TXT: u16 = 16;
const SRV: u16 = 33;
const ANY: u16 = 255;
const INTERNET: u16 = 1;
/// Said of a record nobody else has one of the same name of (RFC 6762, 10.2).
const ONLY_ONE: u16 = 0x8000;
/// Header flags of an answer: a response, authoritative.
const ANSWER: u16 = 0x8400;

/// A show, as its computer announces it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub tag: ShowTag,
    pub name: String,
    pub computer: String,
    pub port: u16,
    /// The protocol its computer speaks.
    pub protocol: u32,
    /// How long this holds without being said again; zero: it is not shared any more.
    pub life: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    /// Somebody looks for shows.
    Asks,
    /// openLab says one show in each message; a second one in it is not read.
    Says(Said),
}

/// Asks who shares shows.
pub fn question() -> Vec<u8> {
    let mut w = Writer::new(0, 1, 0);
    w.name(&SERVICE);
    w.u16(PTR);
    w.u16(INTERNET);
    w.0
}

/// Says one show, to the network this computer has the address `own` on.
pub fn answer(show: &Said, own: Ipv4Addr) -> Vec<u8> {
    let [service, protocol, local] = SERVICE;
    let tag = show.tag.as_str();
    let instance = [tag, service, protocol, local];
    // A name of its own, so as not to claim one the system announces.
    let host = [tag, local];
    let life = u32::try_from(show.life.as_secs()).unwrap_or(0);
    let mut w = Writer::new(ANSWER, 0, 4);
    w.record(&SERVICE, PTR, INTERNET, life, |w| w.name(&instance));
    w.record(&instance, SRV, INTERNET | ONLY_ONE, life, |w| {
        w.u16(0);
        w.u16(0);
        w.u16(show.port);
        w.name(&host);
    });
    w.record(&instance, TXT, INTERNET | ONLY_ONE, life, |w| {
        w.text(&format!("v={}", show.protocol));
        w.text(&format!("n={}", fit(&show.name, MAX_SHOW_NAME_BYTES)));
        w.text(&format!(
            "c={}",
            fit(&show.computer, MAX_COMPUTER_NAME_BYTES)
        ));
    });
    w.record(&host, A, INTERNET | ONLY_ONE, life, |w| {
        w.0.extend_from_slice(&own.octets());
    });
    w.0
}

/// Reads a message from the network. `None`: it is not about shows, or not to be understood.
pub fn read(bytes: &[u8]) -> Option<Packet> {
    let mut r = Reader { bytes, at: 0 };
    let _id = r.u16()?;
    let flags = r.u16()?;
    let questions = usize::from(r.u16()?);
    let records = usize::from(r.u16()?) + usize::from(r.u16()?) + usize::from(r.u16()?);
    // Of the header's flags only what kind of message it is: a query or a response.
    if flags & 0x7800 != 0 {
        return None;
    }
    if flags & 0x8000 == 0 {
        for _ in 0..questions.min(MAX_ENTRIES) {
            let name = r.name()?;
            let (kind, _class) = (r.u16()?, r.u16()?);
            // The service, or one show of it, for whoever looks at that alone.
            if name.is_service() && matches!(kind, PTR | ANY)
                || name.show().is_some() && matches!(kind, SRV | TXT | ANY)
            {
                return Some(Packet::Asks);
            }
        }
        return None;
    }
    for _ in 0..questions.min(MAX_ENTRIES) {
        r.name()?;
        r.skip(4)?;
    }
    let mut place: Option<(ShowTag, u16, u32)> = None;
    let mut texts: Option<(ShowTag, Texts)> = None;
    for _ in 0..records.min(MAX_ENTRIES) {
        let name = r.name()?;
        let (kind, _class, life) = (r.u16()?, r.u16()?, r.u32()?);
        let length = usize::from(r.u16()?);
        let start = r.at;
        r.skip(length)?;
        let mut data = Reader {
            bytes: bytes.get(..r.at)?,
            at: start,
        };
        match (kind, name.show()) {
            (SRV, Some(tag)) if place.is_none() => {
                data.skip(4)?;
                place = Some((tag, data.u16()?, life));
            }
            (TXT, Some(tag)) if texts.is_none() => texts = Some((tag, Texts::read(&mut data)?)),
            _ => {}
        }
    }
    let ((tag, port, life), (same, texts)) = (place?, texts?);
    let life = Duration::from_secs(life.into());
    if tag != same || port == 0 {
        return None;
    }
    Some(Packet::Says(Said {
        tag,
        name: texts.name?,
        computer: texts.computer?,
        port,
        protocol: texts.protocol?,
        life,
    }))
}

/// What a show's texts say, fit to be shown. Unknown keys are left for later versions.
#[derive(Default)]
struct Texts {
    protocol: Option<u32>,
    name: Option<String>,
    computer: Option<String>,
}

impl Texts {
    fn read(data: &mut Reader<'_>) -> Option<Self> {
        let mut texts = Self::default();
        for _ in 0..MAX_TEXTS {
            if data.at >= data.bytes.len() {
                break;
            }
            let length = usize::from(data.u8()?);
            let Ok(text) = std::str::from_utf8(data.take(length)?) else {
                continue;
            };
            let shown = |text: &str, max| Some(fit(text, max)).filter(|text| !text.is_empty());
            match text.split_once('=') {
                Some(("v", version)) => texts.protocol = version.parse().ok(),
                Some(("n", name)) => texts.name = shown(name, MAX_SHOW_NAME_BYTES),
                Some(("c", name)) => texts.computer = shown(name, MAX_COMPUTER_NAME_BYTES),
                _ => {}
            }
        }
        Some(texts)
    }
}

/// A name's parts, in lower case (DNS names are the same in either).
struct Name(Vec<String>);

impl Name {
    fn ends_the_service(parts: &[String]) -> bool {
        parts.iter().map(String::as_str).eq(SERVICE)
    }

    fn is_service(&self) -> bool {
        Self::ends_the_service(&self.0)
    }

    /// The show it names.
    fn show(&self) -> Option<ShowTag> {
        let (tag, service) = self.0.split_first()?;
        if !Self::ends_the_service(service) {
            return None;
        }
        ShowTag::try_from(tag.clone()).ok()
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let taken = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(taken)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.take(count).map(|_| ())
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    /// Reads a name, which may go on at an earlier place of the message. Each such jump goes
    /// further back than the one before, so none goes round.
    fn name(&mut self) -> Option<Name> {
        let mut parts = Vec::new();
        let mut length = 0;
        let mut back = Reader {
            bytes: self.bytes,
            at: self.at,
        };
        let mut jumped = false;
        let mut earliest = self.at;
        loop {
            let first = back.u8()?;
            match first {
                0 => break,
                1..=63 => {
                    let part = back.take(first.into())?;
                    length += part.len() + 1;
                    if length > MAX_NAME_BYTES {
                        return None;
                    }
                    parts.push(String::from_utf8_lossy(part).to_ascii_lowercase());
                }
                0xc0.. => {
                    let to = usize::from(u16::from_be_bytes([first & 0x3f, back.u8()?]));
                    if !jumped {
                        self.at = back.at;
                        jumped = true;
                    }
                    if to >= earliest {
                        return None;
                    }
                    earliest = to;
                    back.at = to;
                }
                _ => return None,
            }
        }
        if !jumped {
            self.at = back.at;
        }
        Some(Name(parts))
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn new(flags: u16, questions: u16, answers: u16) -> Self {
        let mut w = Self(Vec::with_capacity(512));
        for word in [0, flags, questions, answers, 0, 0] {
            w.u16(word);
        }
        w
    }

    fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_be_bytes());
    }

    /// Every part is one of ours, far under the 63 bytes there may be.
    fn name(&mut self, parts: &[&str]) {
        for part in parts {
            self.text(part);
        }
        self.0.push(0);
    }

    /// A length, then the text: every one is cut to under 256 bytes by whoever gives it.
    fn text(&mut self, text: &str) {
        let length = u8::try_from(text.len()).unwrap_or(0);
        self.0.push(length);
        let bytes = text.as_bytes().get(..length.into()).unwrap_or(&[]);
        self.0.extend_from_slice(bytes);
    }

    fn record(
        &mut self,
        name: &[&str],
        kind: u16,
        class: u16,
        life: u32,
        data: impl FnOnce(&mut Self),
    ) {
        self.name(name);
        self.u16(kind);
        self.u16(class);
        self.0.extend_from_slice(&life.to_be_bytes());
        let mut inside = Self(Vec::new());
        data(&mut inside);
        self.u16(u16::try_from(inside.0.len()).unwrap_or(0));
        self.0.extend_from_slice(&inside.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show() -> Said {
        Said {
            tag: ShowTag::from_bytes([7; ShowTag::BYTES]),
            name: "Hamlet \u{2013} Akt 1".into(),
            computer: "Booth".into(),
            port: 53100,
            protocol: 3,
            life: Duration::from_secs(120),
        }
    }

    #[test]
    fn what_is_said_reads_back_and_a_question_is_known() {
        let own = Ipv4Addr::new(192, 0, 2, 7);
        assert_eq!(read(&answer(&show(), own)), Some(Packet::Says(show())));
        assert_eq!(read(&question()), Some(Packet::Asks));
        // Another service's question and answer are not.
        let mut other = Writer::new(0, 1, 0);
        other.name(&["_http", "_tcp", "local"]);
        other.u16(PTR);
        other.u16(INTERNET);
        assert_eq!(read(&other.0), None);
    }

    /// Nobody can put a control or direction character on the screen or in the log.
    #[test]
    fn names_are_cut_and_cleaned_of_what_could_disguise_them() {
        let hostile = Said {
            name: format!("a\u{202e}b\n\u{7}{}", "x".repeat(400)),
            computer: "Bo\u{0}oth\r\n%s {}".into(),
            ..show()
        };
        // As a stranger would send it: not cleaned first.
        let instance = [hostile.tag.as_str(), SERVICE[0], SERVICE[1], SERVICE[2]];
        let mut w = Writer::new(ANSWER, 0, 2);
        w.record(&instance, SRV, INTERNET, 120, |w| {
            w.0.extend_from_slice(&[0, 0, 0, 0, 1, 1, 0]);
        });
        w.record(&instance, TXT, INTERNET, 120, |w| {
            w.text("v=3");
            w.text(&format!("n={}", hostile.name.get(..240).unwrap()));
            w.text(&format!("c={}", hostile.computer));
        });
        let Some(Packet::Says(said)) = read(&w.0) else {
            panic!("not read");
        };
        assert!(
            said.name.starts_with("abxx") && said.name.len() == MAX_SHOW_NAME_BYTES,
            "{said:?}"
        );
        assert_eq!(said.computer, "Booth%s {}");
    }

    /// A name that points at itself or forwards, one that is too long, and a message cut off
    /// anywhere are let go of.
    #[test]
    fn a_damaged_message_is_let_go_of() {
        let whole = answer(&show(), Ipv4Addr::LOCALHOST);
        for end in 0..whole.len() {
            assert_eq!(read(whole.get(..end).unwrap()), None, "cut at {end}");
        }
        for pointer in [[0xc0, 12], [0xc0, 40]] {
            let mut w = Writer::new(0, 1, 0);
            w.0.extend_from_slice(&pointer);
            w.0.extend_from_slice(&[0; 40]);
            assert_eq!(read(&w.0), None);
        }
        let mut w = Writer::new(0, 1, 0);
        for _ in 0..100 {
            w.text("abcdefgh");
        }
        assert_eq!(read(&w.0), None);
    }
}
