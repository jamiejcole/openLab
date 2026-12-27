// SPDX-License-Identifier: GPL-3.0-or-later

//! What two engines say to each other over the link: length-prefixed frames of a few fixed
//! messages. Read from strangers, so every length is checked before anything is kept, and bytes
//! left over are an error.
//!
//! A frame is its body's length (4 bytes, big-endian) and the body: a tag byte, then the
//! message's fields. Numbers are big-endian; text is its length in one byte, then UTF-8.
//!
//! A show's own messages, the JSON the apps are sent too, cross it in parts ([`PART_BYTES`]), so
//! that a ping or a stop never waits for the end of a long one.

use openlab_core::protocol::{MAX_CLIENT_FRAME_BYTES, MAX_SERVER_FRAME_BYTES};
use openlab_core::{
    CollabRights, GuestRights, MAX_COMPUTER_NAME_BYTES, WorkspaceId, computer_name_problem,
    is_invisible,
};

use super::keys::Proof;

/// The longest body before the other side is accepted. A hello is at most about 200 bytes.
pub const MAX_FRAME_BYTES: usize = 1024;
/// The most of a show message in one frame.
pub const PART_BYTES: usize = 16 * 1024;
/// The longest body of an accepted link: a part and what is said of it.
pub const MAX_PART_FRAME_BYTES: usize = PART_BYTES + 16;
/// The longest version string, in bytes.
pub const MAX_VERSION_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("a frame of a length no message has")]
    FrameLength,
    #[error("a message that cannot be read")]
    Message,
    #[error("a show message over its limit")]
    TooLong,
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
    /// Joining again too soon, too many codes waiting to be tested, or sharing is just being
    /// switched off.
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
    /// The show was closed on the show computer.
    ShowClosed,
}

/// Which of a guest's two streams a part belongs to: a message of one goes between the parts of a
/// message of the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// What takes effect in the order it was sent.
    Ordered,
    /// Stops, which go ahead of everything.
    Urgent,
}

/// What follows a part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// More of its message.
    More,
    /// Nothing: the message is whole.
    Whole,
    /// Nothing: the sender takes back what it sent of this message.
    TakenBack,
}

/// From the joining computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromGuest {
    Hello(Hello),
    Pong {
        seq: u64,
    },
    Bye,
    /// Asks for a place at a show, once accepted; `None`: the only one that is shared. The answer
    /// is a `result` (`ok`, `shared_shows` or the refusal) in parts.
    Join {
        workspace: Option<WorkspaceId>,
    },
    /// Of a `ClientMessage`.
    Part {
        stream: Stream,
        end: End,
        /// When it was asked for, on the show computer's clock as its pings tell it.
        sent: Option<u64>,
        bytes: Vec<u8>,
    },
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
    /// What the guest may do now.
    Rights(GuestRights),
    /// The answer to its `Join` waits for the operator, who is asked whether to let it in.
    Asked,
    /// Of a `ServerMessage`.
    Part {
        end: End,
        bytes: Vec<u8>,
    },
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
const BYES: [Bye; 5] = [
    Bye::Off,
    Bye::AccessEnded,
    Bye::Forgotten,
    Bye::Replaced,
    Bye::ShowClosed,
];
const STREAMS: [Stream; 2] = [Stream::Ordered, Stream::Urgent];
const ENDS: [End; 3] = [End::More, End::Whole, End::TakenBack];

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

/// This computer's name as others can be shown it, whatever the system calls it.
pub fn shown_computer_name(name: &str) -> String {
    let name = fit(name, MAX_COMPUTER_NAME_BYTES);
    if name.is_empty() {
        "Computer".to_owned()
    } else {
        name
    }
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

    fn flag(&mut self) -> Result<bool, WireError> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(WireError::Message),
        }
    }

    fn rights(&mut self) -> Result<CollabRights, WireError> {
        Ok(CollabRights {
            view: self.flag()?,
            edit: self.flag()?,
            control: self.flag()?,
        })
    }

    /// Everything left: a part's bytes.
    fn rest(&mut self) -> Result<Vec<u8>, WireError> {
        let rest = std::mem::take(&mut self.0);
        if rest.len() > PART_BYTES {
            return Err(WireError::Message);
        }
        Ok(rest.to_vec())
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
            Self::Join { workspace: None } => Writer::new(4).bytes(&[0]),
            Self::Join {
                workspace: Some(id),
            } => Writer::new(4).bytes(&[1]).bytes(id.0.as_bytes()),
            Self::Part {
                stream,
                end,
                sent,
                bytes,
            } => Writer::new(5)
                .bytes(&[index_of(&STREAMS, stream), index_of(&ENDS, end)])
                .bytes(&[u8::from(sent.is_some())])
                .bytes(&sent.unwrap_or(0).to_be_bytes())
                .bytes(bytes),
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
            4 => Self::Join {
                workspace: match r.flag()? {
                    false => None,
                    true => Some(WorkspaceId(uuid::Uuid::from_bytes(r.array()?))),
                },
            },
            5 => Self::Part {
                stream: r.one_of(&STREAMS)?,
                end: r.one_of(&ENDS)?,
                sent: {
                    let (known, ms) = (r.flag()?, u64::from_be_bytes(r.array()?));
                    if !known && ms != 0 {
                        return Err(WireError::Message);
                    }
                    known.then_some(ms)
                },
                bytes: r.rest()?,
            },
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
            Self::Rights(rights) => {
                let flags = |r: &CollabRights| [r.view, r.edit, r.control].map(u8::from);
                Writer::new(5)
                    .bytes(&flags(&rights.now))
                    .bytes(&flags(&rights.given))
            }
            Self::Part { end, bytes } => Writer::new(6).bytes(&[index_of(&ENDS, end)]).bytes(bytes),
            Self::Asked => Writer::new(7),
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
            5 => Self::Rights(GuestRights {
                now: r.rights()?,
                given: r.rights()?,
            }),
            6 => Self::Part {
                end: r.one_of(&ENDS)?,
                bytes: r.rest()?,
            },
            7 => Self::Asked,
            _ => return Err(WireError::Message),
        };
        r.end(message)
    }
}

/// Cuts received bytes into frames. Holds at most what one read brought and one frame.
#[derive(Debug)]
pub struct Frames {
    held: Vec<u8>,
    limit: usize,
}

impl Default for Frames {
    fn default() -> Self {
        Self {
            held: Vec::new(),
            limit: MAX_FRAME_BYTES,
        }
    }
}

impl Frames {
    /// The other side was accepted: parts of show messages may come.
    pub fn accept_parts(&mut self) {
        self.limit = MAX_PART_FRAME_BYTES;
    }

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
        if length == 0 || length > self.limit {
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

/// Puts the parts of one stream's messages together. Holds at most one message.
#[derive(Debug)]
pub struct Parts {
    held: Vec<u8>,
    limit: usize,
}

impl Parts {
    /// Of a guest's messages.
    pub fn of_guest() -> Self {
        Self::up_to(MAX_CLIENT_FRAME_BYTES)
    }

    /// Of the show computer's.
    pub fn of_host() -> Self {
        Self::up_to(MAX_SERVER_FRAME_BYTES)
    }

    fn up_to(limit: usize) -> Self {
        Self {
            held: Vec::new(),
            limit,
        }
    }

    /// The whole message, if this part ends it.
    pub fn add(&mut self, end: End, bytes: &[u8]) -> Result<Option<String>, WireError> {
        if self.held.len().saturating_add(bytes.len()) > self.limit {
            return Err(WireError::TooLong);
        }
        self.held.extend_from_slice(bytes);
        match end {
            End::More => Ok(None),
            End::TakenBack => {
                self.held = Vec::new();
                Ok(None)
            }
            End::Whole => String::from_utf8(std::mem::take(&mut self.held))
                .map(Some)
                .map_err(|_| WireError::Message),
        }
    }
}

/// A message on its way out in parts.
#[derive(Debug)]
pub struct Cut {
    text: String,
    at: usize,
}

impl Cut {
    pub fn new(text: String) -> Self {
        Self { text, at: 0 }
    }

    /// The next part. After one that ends the message there is none to ask for.
    pub fn next_part(&mut self) -> (End, Vec<u8>) {
        let rest = self.text.as_bytes().get(self.at..).unwrap_or_default();
        let part = rest.get(..PART_BYTES).unwrap_or(rest).to_vec();
        self.at = self.at.saturating_add(part.len());
        let end = if part.len() == rest.len() {
            End::Whole
        } else {
            End::More
        };
        (end, part)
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
            FromGuest::Join { workspace: None },
            FromGuest::Join {
                workspace: Some(WorkspaceId(uuid::Uuid::from_u128(7))),
            },
            FromGuest::Part {
                stream: Stream::Ordered,
                end: End::More,
                sent: None,
                bytes: vec![1; PART_BYTES],
            },
            FromGuest::Part {
                stream: Stream::Urgent,
                end: End::TakenBack,
                sent: Some(u64::MAX),
                bytes: vec![],
            },
        ];
        let mut host = vec![
            FromHost::Welcome(hello(Some(Proof([1; 32])))),
            FromHost::Ping {
                seq: 1,
                clock_ms: 2,
            },
            FromHost::Rights(GuestRights::new(CollabRights::ALL, true)),
            FromHost::Asked,
            FromHost::Part {
                end: End::Whole,
                bytes: vec![2; PART_BYTES],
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
            frames.accept_parts();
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

    /// A message comes out of its parts as it went in, one taken back never does, and none grows
    /// past its limit.
    #[test]
    fn a_message_in_parts_is_whole_or_nothing() {
        let mut parts = Parts::up_to(3 * PART_BYTES);
        for length in [0, 1, PART_BYTES, PART_BYTES + 1, 3 * PART_BYTES] {
            let text = "x".repeat(length);
            let mut cut = Cut::new(text.clone());
            let whole = loop {
                let (end, bytes) = cut.next_part();
                assert!(bytes.len() <= PART_BYTES);
                let got = parts.add(end, &bytes).unwrap();
                assert_eq!(got.is_some(), end == End::Whole);
                if let Some(whole) = got {
                    break whole;
                }
            };
            assert_eq!(whole, text);
        }
        assert_eq!(parts.add(End::More, b"never"), Ok(None));
        assert_eq!(parts.add(End::TakenBack, b""), Ok(None));
        assert_eq!(parts.add(End::Whole, b"this"), Ok(Some("this".into())));
        assert_eq!(parts.add(End::Whole, &[0xff]), Err(WireError::Message));
        let full = [0; PART_BYTES];
        for _ in 0..3 {
            assert_eq!(parts.add(End::More, &full), Ok(None));
        }
        assert_eq!(parts.add(End::More, b"x"), Err(WireError::TooLong));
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
        for name in ["", " \n\u{200b}", &"é".repeat(200), "Sam\u{2019}s Mac"] {
            assert_eq!(computer_name_problem(&shown_computer_name(name)), None);
        }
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
