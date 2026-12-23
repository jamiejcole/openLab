// SPDX-License-Identifier: GPL-3.0-or-later

//! What two engines say to each other over the link before any show message: length-prefixed
//! frames of a few fixed messages. Read from strangers, so every length is checked before
//! anything is kept, and bytes left over are an error.
//!
//! A frame is its body's length (4 bytes, big-endian) and the body: a tag byte, then the
//! message's fields. Numbers are big-endian; text is its length in one byte, then UTF-8.

use openlab_core::{MAX_COMPUTER_NAME_BYTES, computer_name_problem, is_invisible};

use super::keys::Proof;

/// The longest body. A hello is at most about 200 bytes.
pub const MAX_FRAME_BYTES: usize = 1024;
/// The longest version string, in bytes.
pub const MAX_VERSION_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("a frame of a length no message has")]
    FrameLength,
    #[error("a message that cannot be read")]
    Message,
}

/// How each side introduces itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    /// `PROTOCOL_VERSION` of the show messages; the two must be equal.
    pub protocol: u32,
    /// The openLab version, for people.
    pub version: String,
    /// The computer's name, for people. Whoever sends it chose it; one it cannot be listed by
    /// ([`computer_name_problem`]) is not a hello.
    pub name: String,
    /// On a first join: that the sender knows the code.
    pub proof: Option<Proof>,
}

/// Why the show computer turned a computer away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The two run different protocol versions.
    Version,
    /// This computer is not known here (any more): it needs a code.
    CodeNeeded,
    /// Not the code shown now: mistyped, used or expired.
    WrongCode,
    /// Too many wrong codes: wait half a minute.
    Locked,
    /// Joining again too soon, or sharing is just being switched off.
    Wait,
    /// Known here, and not allowed to watch.
    NoAccess,
    /// As many computers are connected as may be.
    Full,
    /// The show computer could not keep the new computer in its list.
    NotKept,
}

/// Why the show computer ended a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bye {
    /// Sharing was switched off, or openLab quit.
    Off,
    /// This computer may not watch any more.
    AccessEnded,
    /// This computer was forgotten: it needs a code.
    Forgotten,
    /// This computer connected again; the newer link holds.
    Replaced,
}

/// From the joining computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromGuest {
    Hello(Hello),
    Pong { seq: u64 },
    Bye,
}

/// From the show computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromHost {
    /// The first frame of an accepted link.
    Welcome(Hello),
    /// The only frame of a refused one, with the show computer's versions.
    Refused {
        why: Refusal,
        protocol: u32,
        version: String,
    },
    /// `clock_ms`: the show computer's monotonic clock.
    Ping {
        seq: u64,
        clock_ms: u64,
    },
    Bye(Bye),
}

const REFUSALS: [Refusal; 8] = [
    Refusal::Version,
    Refusal::CodeNeeded,
    Refusal::WrongCode,
    Refusal::Locked,
    Refusal::Wait,
    Refusal::NoAccess,
    Refusal::Full,
    Refusal::NotKept,
];
const BYES: [Bye; 4] = [Bye::Off, Bye::AccessEnded, Bye::Forgotten, Bye::Replaced];

/// `text` as a name or version may be sent: no control, invisible or direction characters
/// (they could disguise what a log line or a list says), cut to `max` bytes.
pub(super) fn fit(text: &str, max: usize) -> String {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .collect();
    let mut end = 0;
    let clean = clean.trim();
    for (at, c) in clean.char_indices() {
        if at + c.len_utf8() > max {
            break;
        }
        end = at + c.len_utf8();
    }
    // Trimmed again, so what is sent reads back as it is.
    clean.get(..end).unwrap_or("").trim_end().to_owned()
}

struct Writer(Vec<u8>);

impl Writer {
    fn new(tag: u8) -> Self {
        // The length goes in front once it is known.
        Self(vec![0, 0, 0, 0, tag])
    }

    fn bytes(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(bytes);
        self
    }

    fn text(self, text: &str, max: usize) -> Self {
        let text = fit(text, max);
        // Every `max` is under 256.
        self.bytes(&[u8::try_from(text.len()).unwrap_or(0)])
            .bytes(text.as_bytes())
    }

    fn hello(self, hello: &Hello) -> Self {
        let w = self
            .bytes(&hello.protocol.to_be_bytes())
            .text(&hello.version, MAX_VERSION_BYTES)
            .text(&hello.name, MAX_COMPUTER_NAME_BYTES);
        match &hello.proof {
            None => w.bytes(&[0]),
            Some(proof) => w.bytes(&[1]).bytes(&proof.0),
        }
    }

    fn frame(mut self) -> Vec<u8> {
        let length = u32::try_from(self.0.len().saturating_sub(4)).unwrap_or(0);
        for (slot, byte) in self.0.iter_mut().zip(length.to_be_bytes()) {
            *slot = byte;
        }
        self.0
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(WireError::Message)?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        self.take(N)?.try_into().map_err(|_| WireError::Message)
    }

    fn byte(&mut self) -> Result<u8, WireError> {
        self.array::<1>().map(|[b]| b)
    }

    fn text(&mut self, max: usize) -> Result<String, WireError> {
        let length = usize::from(self.byte()?);
        let text = std::str::from_utf8(self.take(length)?).map_err(|_| WireError::Message)?;
        // Only what `fit` leaves alone, so a message has one spelling.
        if fit(text, max) != text {
            return Err(WireError::Message);
        }
        Ok(text.to_owned())
    }

    fn hello(&mut self) -> Result<Hello, WireError> {
        let protocol = u32::from_be_bytes(self.array()?);
        let version = self.text(MAX_VERSION_BYTES)?;
        let name = self.text(MAX_COMPUTER_NAME_BYTES)?;
        if computer_name_problem(&name).is_some() {
            return Err(WireError::Message);
        }
        Ok(Hello {
            protocol,
            version,
            name,
            proof: match self.byte()? {
                0 => None,
                1 => Some(Proof(self.array()?)),
                _ => return Err(WireError::Message),
            },
        })
    }

    /// The entry a byte names in a list both sides know, in the list's order.
    fn one_of<T: Copy>(&mut self, all: &[T]) -> Result<T, WireError> {
        let i = usize::from(self.byte()?);
        all.get(i).copied().ok_or(WireError::Message)
    }

    fn end<T>(self, message: T) -> Result<T, WireError> {
        if self.0.is_empty() {
            Ok(message)
        } else {
            Err(WireError::Message)
        }
    }
}

fn index_of<T: PartialEq>(all: &[T], one: &T) -> u8 {
    all.iter()
        .position(|x| x == one)
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(u8::MAX)
}

impl FromGuest {
    /// The whole frame, length included.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello(hello) => Writer::new(1).hello(hello),
            Self::Pong { seq } => Writer::new(2).bytes(&seq.to_be_bytes()),
            Self::Bye => Writer::new(3),
        }
        .frame()
    }

    /// A frame's body.
    pub fn decode(body: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader(body);
        let message = match r.byte()? {
            1 => Self::Hello(r.hello()?),
            2 => Self::Pong {
                seq: u64::from_be_bytes(r.array()?),
            },
            3 => Self::Bye,
            _ => return Err(WireError::Message),
        };
        r.end(message)
    }
}

impl FromHost {
    /// The whole frame, length included.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Welcome(hello) => Writer::new(1).hello(hello),
            Self::Refused {
                why,
                protocol,
                version,
            } => Writer::new(2)
                .bytes(&[index_of(&REFUSALS, why)])
                .bytes(&protocol.to_be_bytes())
                .text(version, MAX_VERSION_BYTES),
            Self::Ping { seq, clock_ms } => Writer::new(3)
                .bytes(&seq.to_be_bytes())
                .bytes(&clock_ms.to_be_bytes()),
            Self::Bye(why) => Writer::new(4).bytes(&[index_of(&BYES, why)]),
        }
        .frame()
    }

    /// A frame's body.
    pub fn decode(body: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader(body);
        let message = match r.byte()? {
            1 => Self::Welcome(r.hello()?),
            2 => Self::Refused {
                why: r.one_of(&REFUSALS)?,
                protocol: u32::from_be_bytes(r.array()?),
                version: r.text(MAX_VERSION_BYTES)?,
            },
            3 => Self::Ping {
                seq: u64::from_be_bytes(r.array()?),
                clock_ms: u64::from_be_bytes(r.array()?),
            },
            4 => Self::Bye(r.one_of(&BYES)?),
            _ => return Err(WireError::Message),
        };
        r.end(message)
    }
}

/// Cuts received bytes into frames. Holds at most what one read brought and one frame.
#[derive(Debug, Default)]
pub struct Frames {
    held: Vec<u8>,
}

impl Frames {
    pub fn push(&mut self, bytes: &[u8]) {
        self.held.extend_from_slice(bytes);
    }

    /// The next whole frame's body. A length no message has is an error as soon as it is read,
    /// not once its bytes have come.
    pub fn next_body(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        let Some((length, rest)) = self.held.split_first_chunk::<4>() else {
            return Ok(None);
        };
        let length = usize::try_from(u32::from_be_bytes(*length)).unwrap_or(usize::MAX);
        if length == 0 || length > MAX_FRAME_BYTES {
            return Err(WireError::FrameLength);
        }
        let Some(body) = rest.get(..length) else {
            return Ok(None);
        };
        let body = body.to_vec();
        self.held.drain(..4 + length);
        Ok(Some(body))
    }

    /// Bytes received and not yet given out.
    pub fn held(&self) -> usize {
        self.held.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(proof: Option<Proof>) -> Hello {
        Hello {
            protocol: 7,
            version: "0.1.0".into(),
            name: "Régie".into(),
            proof,
        }
    }

    #[test]
    fn every_message_survives_the_wire_in_any_pieces() {
        let guest = [
            FromGuest::Hello(hello(None)),
            FromGuest::Hello(hello(Some(Proof([9; 32])))),
            FromGuest::Pong { seq: u64::MAX },
            FromGuest::Bye,
        ];
        let mut host = vec![
            FromHost::Welcome(hello(Some(Proof([1; 32])))),
            FromHost::Ping {
                seq: 1,
                clock_ms: 2,
            },
        ];
        host.extend(REFUSALS.map(|why| FromHost::Refused {
            why,
            protocol: 3,
            version: "9".into(),
        }));
        host.extend(BYES.map(FromHost::Bye));
        let bytes: Vec<u8> = guest
            .iter()
            .map(FromGuest::encode)
            .chain(host.iter().map(FromHost::encode))
            .flatten()
            .collect();
        for piece in [1, 3, bytes.len()] {
            let mut frames = Frames::default();
            let mut bodies = Vec::new();
            for chunk in bytes.chunks(piece) {
                frames.push(chunk);
                while let Some(body) = frames.next_body().unwrap() {
                    bodies.push(body);
                }
            }
            assert_eq!(frames.held(), 0);
            let (a, b) = bodies.split_at(guest.len());
            let a: Vec<_> = a.iter().map(|x| FromGuest::decode(x).unwrap()).collect();
            let b: Vec<_> = b.iter().map(|x| FromHost::decode(x).unwrap()).collect();
            assert_eq!((a.as_slice(), &b), (guest.as_slice(), &host));
        }
    }

    #[test]
    fn a_huge_or_empty_frame_is_refused_from_its_length_alone() {
        for length in [0, MAX_FRAME_BYTES as u32 + 1, u32::MAX] {
            let mut frames = Frames::default();
            frames.push(&length.to_be_bytes());
            assert_eq!(frames.next_body(), Err(WireError::FrameLength));
        }
    }

    #[test]
    fn a_name_cannot_disguise_itself_and_leftovers_are_refused() {
        let sly = FromGuest::Hello(Hello {
            name: format!(" a\n\u{202e}{}", "é".repeat(80)),
            ..hello(None)
        });
        let FromGuest::Hello(read) = FromGuest::decode(&sly.encode()[4..]).unwrap() else {
            panic!("not a hello");
        };
        assert_eq!(read.name, format!("a{}", "é".repeat(63)));
        // Cut at a space, or a space behind a character that goes: still sent as it reads back.
        assert_eq!(fit("ab cd", 3), "ab");
        assert_eq!(fit("\u{200b} a", 9), "a");
        for hidden in [
            '\u{61c}',
            '\u{ad}',
            '\u{3164}',
            '\u{e0041}',
            '\u{202e}',
            '\u{fe0f}',
        ] {
            assert_eq!(fit(&format!("a{hidden}b"), 9), "ab", "{hidden:?}");
        }
        let mut raw = vec![2];
        raw.extend(5u64.to_be_bytes());
        assert!(FromGuest::decode(&raw).is_ok());
        raw.push(0);
        assert_eq!(FromGuest::decode(&raw), Err(WireError::Message));
        // The same name sent raw, by a peer that does not clean it.
        let mut raw = vec![1, 0, 0, 0, 7, 0, 2, b'a', b'\n', 0];
        assert_eq!(FromGuest::decode(&raw), Err(WireError::Message));
        // None at all.
        assert_eq!(
            FromGuest::decode(&[1, 0, 0, 0, 7, 0, 0, 0]),
            Err(WireError::Message)
        );
        raw[8] = b'b';
        assert!(FromGuest::decode(&raw).is_ok());
    }
}
