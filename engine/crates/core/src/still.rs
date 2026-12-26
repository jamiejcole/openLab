// SPDX-License-Identifier: GPL-3.0-or-later

//! The small picture of a Video cue's file that another computer working on the show is sent
//! (NET-06): it has no such file, so its Geometry preview draws this. It crosses in pieces, each
//! asked for after the one before, so that nothing else waits behind more than one of them.
//! Neither computer trusts the other: a piece is judged ([`StillPiece::is_sound`]) before it is
//! put together ([`StillParts`]).

use serde::{Deserialize, Serialize};

use crate::first_frame::FirstFrame;
use crate::model::CueId;
use crate::protocol::Request;

/// The longest side of a still sent, in pixels.
pub const MAX_STILL_SIDE: u32 = 320;
/// The most pixels a file's own picture may have for a still to be made of it: decoding a larger
/// one costs the show computer too much.
pub const MAX_STILL_SOURCE_PIXELS: u64 = 4096 * 4096;
/// Bytes of pixels in one piece, but for the last. A multiple of 3, so every piece but the last
/// is whole base64, and with its message it fits one part of the link.
pub const STILL_PIECE_BYTES: usize = 12_000;
/// Bytes of pixels in the largest still.
pub const MAX_STILL_BYTES: usize = (MAX_STILL_SIDE as usize) * (MAX_STILL_SIDE as usize) * 4;
/// Characters of what names a still.
const ID_LENGTH: usize = 32;

/// Whether `id` can be a still's name: 32 characters of lower-case hexadecimal, worked out from
/// its pixels, so equal pictures have equal names on every computer and after every restart.
pub fn is_still_id(id: &str) -> bool {
    id.len() == ID_LENGTH && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Answer to `cue_still`: a part of the still's pixels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillPiece {
    /// Which still it is of ([`is_still_id`]).
    pub still: String,
    pub width: u32,
    pub height: u32,
    /// Where in the pixels the piece begins, in bytes.
    pub from: u32,
    /// Its pixels in base64: four bytes each (red, green, blue, alpha, the colours multiplied by
    /// the alpha), in rows from the top. Empty: the asker has this still already.
    pub pixels: String,
}

impl StillPiece {
    /// The piece's bytes, if it is one an engine sends: a still of a size there is, and all of
    /// its pixels from `from` on that fit one piece, or none at all from its start.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        let side = |n: u32| (1..=MAX_STILL_SIDE).contains(&n);
        if !is_still_id(&self.still) || !side(self.width) || !side(self.height) {
            return None;
        }
        let from = self.from as usize;
        if self.pixels.is_empty() {
            return (from == 0).then(Vec::new);
        }
        let left = still_bytes((self.width, self.height)).checked_sub(from)?;
        let length = left.min(STILL_PIECE_BYTES);
        // By its length first, so nothing longer is read.
        if !from.is_multiple_of(STILL_PIECE_BYTES) || self.pixels.len() != length.div_ceil(3) * 4 {
            return None;
        }
        from_base64(&self.pixels).filter(|bytes| bytes.len() == length)
    }

    pub fn is_sound(&self) -> bool {
        self.bytes().is_some()
    }
}

fn still_bytes((width, height): (u32, u32)) -> usize {
    (width as usize) * (height as usize) * 4
}

/// A still as the show computer keeps it: written out once, then only copied from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Still {
    id: String,
    size: (u32, u32),
    /// Every pixel, in base64.
    text: String,
}

impl Still {
    /// `None` when the picture is larger than a still may be, or `id` names none.
    pub fn new(id: String, frame: &FirstFrame) -> Option<Self> {
        let (width, height) = frame.size();
        (is_still_id(&id) && width.max(height) <= MAX_STILL_SIDE).then(|| Self {
            id,
            size: (width, height),
            text: to_base64(frame.rgba()),
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The answer to a request for what begins at byte `from`, by somebody who has the still
    /// `have`. From past its end the still is sent from its start: the asker began with another.
    pub fn piece(&self, have: Option<&str>, from: u32) -> StillPiece {
        let at = |from: u32| {
            let start = from as usize / 3 * 4;
            let rest = self.text.get(start..).unwrap_or_default();
            rest.get(..STILL_PIECE_BYTES / 3 * 4).unwrap_or(rest)
        };
        let (from, pixels) = match at(from) {
            _ if have == Some(&self.id) => (0, ""),
            "" => (0, at(0)),
            pixels => (from, pixels),
        };
        StillPiece {
            still: self.id.clone(),
            width: self.size.0,
            height: self.size.1,
            from,
            pixels: pixels.to_owned(),
        }
    }
}

/// What came of a piece.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StillTaken {
    /// The next piece is to be asked for ([`StillParts::request`]).
    More,
    /// The whole still, and its name.
    Whole(String, FirstFrame),
    /// The still that was there already is still the cue's.
    Same,
    /// No engine sends that, or the file changes again and again: the cue has no picture.
    Nothing,
}

/// A still being put together from its pieces.
#[derive(Clone, Debug, Default)]
pub struct StillParts {
    have: Option<String>,
    /// The name and size the pieces so far are of.
    of: Option<(String, (u32, u32))>,
    pixels: Vec<u8>,
    /// The file changed while its pieces came, and they were asked for anew.
    again: bool,
}

impl StillParts {
    /// For a cue whose still `have` is here already.
    pub fn new(have: Option<String>) -> Self {
        Self {
            have,
            ..Self::default()
        }
    }

    /// What to ask for next.
    pub fn request(&self, cue: CueId) -> Request {
        Request::CueStill {
            cue,
            have: self.have.clone().filter(|_| self.of.is_none()),
            from: u32::try_from(self.pixels.len()).unwrap_or(u32::MAX),
        }
    }

    /// Bytes of the picture that have come.
    pub fn arrived(&self) -> usize {
        self.pixels.len()
    }

    /// Takes in the answer to [`Self::request`].
    pub fn take(&mut self, piece: &StillPiece) -> StillTaken {
        let Some(bytes) = piece.bytes() else {
            return StillTaken::Nothing;
        };
        if bytes.is_empty() {
            let same = self.of.is_none() && self.have.as_ref() == Some(&piece.still);
            return if same {
                StillTaken::Same
            } else {
                StillTaken::Nothing
            };
        }
        let of = (piece.still.clone(), (piece.width, piece.height));
        if self.of.as_ref().is_some_and(|was| *was != of) {
            if std::mem::replace(&mut self.again, true) {
                return StillTaken::Nothing;
            }
            self.of = None;
            self.pixels.clear();
            if piece.from != 0 {
                return StillTaken::More;
            }
        }
        if piece.from as usize != self.pixels.len() {
            return StillTaken::Nothing;
        }
        self.pixels.extend_from_slice(&bytes);
        let (id, size) = self.of.insert(of);
        if self.pixels.len() < still_bytes(*size) {
            return StillTaken::More;
        }
        match FirstFrame::new(size.0, size.1, std::mem::take(&mut self.pixels)) {
            Some(frame) => StillTaken::Whole(id.clone(), frame),
            None => StillTaken::Nothing,
        }
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64, padded.
fn to_base64(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4u32 {
            let digit = (bits >> (18 - 6 * i)) & 63;
            let shown = i as usize <= chunk.len();
            let letter = ALPHABET.get(digit as usize).filter(|_| shown);
            text.push(char::from(*letter.unwrap_or(&b'=')));
        }
    }
    text
}

/// The bytes of padded standard base64; `None` for anything else.
fn from_base64(text: &str) -> Option<Vec<u8>> {
    let (groups, rest) = text.as_bytes().as_chunks::<4>();
    if !rest.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(groups.len() * 3);
    for (n, group) in groups.iter().enumerate() {
        let padding = group.iter().rev().take_while(|b| **b == b'=').count();
        if padding > 2 || (padding > 0 && n + 1 != groups.len()) {
            return None;
        }
        let mut bits = 0u32;
        for letter in group.iter().take(4 - padding) {
            bits = bits << 6 | u32::from(digit(*letter)?);
        }
        bits <<= 6 * padding;
        let [_, a, b, c] = bits.to_be_bytes();
        // What the padding leaves over is nothing.
        if (padding > 0 && c != 0) || (padding > 1 && b != 0) {
            return None;
        }
        bytes.extend([a, b, c].iter().take(3 - padding));
    }
    Some(bytes)
}

fn digit(letter: u8) -> Option<u8> {
    Some(match letter {
        b'A'..=b'Z' => letter - b'A',
        b'a'..=b'z' => letter - b'a' + 26,
        b'0'..=b'9' => letter - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::protocol::{
        OkBody, Outcome, RequestId, ResultData, ServerMessage, decode_client, encode_client,
        encode_server,
    };

    fn still(name: char, (width, height): (u32, u32)) -> (Still, FirstFrame) {
        let bytes = still_bytes((width, height));
        let pixels = (0..bytes).map(|i| (i % 251) as u8 ^ name as u8).collect();
        let frame = FirstFrame::new(width, height, pixels).unwrap();
        let id = name.to_string().repeat(ID_LENGTH);
        (Still::new(id, &frame).unwrap(), frame)
    }

    /// A still's size in the file and, under Miri, a smaller one of as few pieces as still check
    /// the same: Miri takes minutes for each megabyte coded.
    fn sized(full: (u32, u32), miri: (u32, u32)) -> (u32, u32) {
        if cfg!(miri) { miri } else { full }
    }

    /// Asks `host` for every piece; it may be another still by the time of each.
    fn fetch(parts: &mut StillParts, host: impl Fn(usize) -> Still) -> (StillTaken, usize) {
        for asked in 0..200 {
            let Request::CueStill { have, from, .. } = parts.request(CueId(uuid::Uuid::nil()))
            else {
                panic!();
            };
            let piece = host(asked).piece(have.as_deref(), from);
            match parts.take(&piece) {
                StillTaken::More => {}
                taken => return (taken, asked + 1),
            }
        }
        panic!("never ends");
    }

    #[test]
    fn a_still_crosses_in_pieces_that_each_fit_one_part_and_not_again_once_it_is_there() {
        // Many pieces, a last one that is not full, one pixel, and one piece filled exactly.
        let cases: &[((u32, u32), usize)] = if cfg!(miri) {
            &[((100, 70), 3), ((1, 1), 1), ((100, 30), 1)]
        } else {
            &[
                ((320, 320), 35),
                ((320, 180), 20),
                ((1, 1), 1),
                ((100, 30), 1),
            ]
        };
        for &(size, pieces) in cases {
            let (host, frame) = still('a', size);
            let (taken, asked) = fetch(&mut StillParts::new(None), |_| host.clone());
            let whole = StillTaken::Whole(host.id().to_owned(), frame);
            assert_eq!((taken, asked), (whole, pieces), "{size:?}");
            let mut again = StillParts::new(Some(host.id().to_owned()));
            assert_eq!(fetch(&mut again, |_| host.clone()), (StillTaken::Same, 1));
            // Another one in its place is sent whole.
            let (other, frame) = still('b', size);
            let mut changed = StillParts::new(Some(host.id().to_owned()));
            let whole = StillTaken::Whole(other.id().to_owned(), frame);
            assert_eq!(fetch(&mut changed, |_| other.clone()), (whole, pieces));
        }
        // The longest message there is.
        let piece = StillPiece {
            from: (MAX_STILL_BYTES - STILL_PIECE_BYTES) as u32,
            width: MAX_STILL_SIDE,
            height: MAX_STILL_SIDE,
            ..still('a', sized((320, 320), (100, 60))).0.piece(None, 0)
        };
        let message = ServerMessage::Result {
            id: RequestId(u64::MAX),
            outcome: Outcome::Ok(OkBody {
                revision: None,
                data: Some(ResultData::CueStill(Box::new(piece))),
            }),
        };
        let length = encode_server(&message).unwrap().len();
        assert!(length <= 16 * 1024, "{length} bytes");
    }

    #[test]
    fn a_file_that_changes_on_the_way_is_begun_again_once_and_never_mixed() {
        let a_size = sized((320, 320), (100, 120));
        let ((a, _), (b, frame)) = (still('a', a_size), still('b', sized((320, 100), (100, 40))));
        // Changed at each place, also past the end of the new one.
        for at in 1..still_bytes(a_size).div_ceil(STILL_PIECE_BYTES) {
            let host = |n| if n < at { a.clone() } else { b.clone() };
            let (taken, _) = fetch(&mut StillParts::new(None), host);
            assert_eq!(taken, StillTaken::Whole(b.id().to_owned(), frame.clone()));
        }
        let host = |n: usize| {
            if n.is_multiple_of(2) {
                a.clone()
            } else {
                b.clone()
            }
        };
        let (taken, asked) = fetch(&mut StillParts::new(None), host);
        assert!(taken == StillTaken::Nothing && asked < 5, "{asked}");
    }

    #[test]
    fn what_no_engine_sends_is_no_picture() {
        let (host, _) = still('a', sized((320, 320), (320, 10)));
        let good = host.piece(None, 0);
        assert!(good.is_sound());
        let bad = |change: fn(&mut StillPiece)| {
            let mut piece = good.clone();
            change(&mut piece);
            assert!(!piece.is_sound(), "{piece:?}");
            assert_eq!(StillParts::new(None).take(&piece), StillTaken::Nothing);
        };
        bad(|p| p.still = "../../etc/passwd".into());
        bad(|p| p.still.push('a'));
        bad(|p| p.width = 0);
        bad(|p| p.height = 321);
        bad(|p| p.width = u32::MAX);
        bad(|p| p.from = 1);
        bad(|p| p.from = u32::MAX);
        bad(|p| p.from = MAX_STILL_BYTES as u32);
        // Short, long, and not base64.
        bad(|p| p.pixels.truncate(400));
        bad(|p| p.pixels.push_str("AAAA"));
        bad(|p| p.pixels.replace_range(..1, "\u{e9}"));
        bad(|p| p.pixels.replace_range(..1, "="));
        bad(|p| p.height = 1);
        // Sound, but nothing that was asked for.
        let later = host.piece(None, STILL_PIECE_BYTES as u32);
        assert_eq!(StillParts::new(None).take(&later), StillTaken::Nothing);
        let same = host.piece(Some(host.id()), 0);
        assert!(same.is_sound());
        assert_eq!(StillParts::new(None).take(&same), StillTaken::Nothing);
        // Nor is a larger picture made one.
        let large = FirstFrame::new(321, 1, vec![0; 1284]).unwrap();
        assert_eq!(Still::new("a".repeat(ID_LENGTH), &large), None);
    }

    #[test]
    fn a_request_names_a_place_a_piece_begins_at() {
        let asked = |have: Option<&str>, from| {
            let request = Request::CueStill {
                cue: CueId(uuid::Uuid::nil()),
                have: have.map(str::to_owned),
                from,
            };
            let id = RequestId(1);
            encode_client(&crate::protocol::ClientMessage::Request { id, request }).is_ok()
        };
        let id = "0123456789abcdef".repeat(2);
        assert!(asked(Some(&id), 0) && asked(None, 24_000));
        assert!(!asked(None, 1) && !asked(None, 12_000 * 40) && !asked(Some("x"), 0));
        let bad = r#"{"type":"request","id":1,"request":{"type":"cue_still","cue":"00000000-0000-0000-0000-000000000000","from":-1}}"#;
        assert!(decode_client(bad).is_err());
    }

    #[test]
    fn base64_goes_round_and_nothing_else_is_read() {
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foobar", "Zm9vYmFy"),
            (&[251, 255, 254], "+//+"),
        ] {
            assert_eq!(to_base64(bytes), text);
            assert_eq!(from_base64(text).as_deref(), Some(bytes));
        }
        for bad in [
            "Z", "Zg=", "Zh==", "Zm9=", "====", "Z===", "Zg==Zg==", "Zm9v\n", "Zm-_",
        ] {
            assert_eq!(from_base64(bad), None, "{bad}");
        }
    }
}
