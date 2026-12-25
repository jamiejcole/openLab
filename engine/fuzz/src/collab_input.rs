// SPDX-License-Identifier: GPL-3.0-or-later

//! The collaboration link's fuzz body: arbitrary bytes as what a stranger may send inside the
//! TLS session, either way round, as what the network says of shared shows, as the pieces of a
//! cue's picture, and what a damaged key file may hold. Never a panic, never more held than a frame
//! and one read, and what decodes encodes back to itself. Shared with the engine's `fuzz_protocol` test.

use openlab_core::first_frame::FirstFrame;
use openlab_core::protocol::{Outcome, Request, ResultData, ServerMessage, decode_server};
use openlab_core::{
    CueId, MAX_STILL_SIDE, STILL_PIECE_BYTES, Still, StillParts, StillPiece, StillTaken,
    guest_message,
};
use openlab_engine::net::collab::{
    Frames, FromGuest, FromHost, Identity, MAX_FRAME_BYTES, MAX_PART_FRAME_BYTES, Packet,
    read_announcement, write_announcement,
};

pub fn run(data: &[u8]) -> Result<(), String> {
    // The length of the pieces the bytes arrive in.
    let piece = usize::from(data.first().copied().unwrap_or(0)) + 1;
    link(data, piece, Frames::default(), MAX_FRAME_BYTES)?;
    let mut accepted = Frames::default();
    accepted.accept_parts();
    link(data, piece, accepted, MAX_PART_FRAME_BYTES)?;
    decode(data)?;
    announced(data)?;
    picture(data)?;
    fetched(data)?;
    let _ = Identity::from_pkcs8(data.to_vec());
    Ok(())
}

/// Reads `data` as it comes over a link whose frames are at most `longest`.
fn link(data: &[u8], piece: usize, mut frames: Frames, longest: usize) -> Result<(), String> {
    'link: for chunk in data.chunks(piece) {
        frames.push(chunk);
        loop {
            match frames.next_body() {
                // The link ends here.
                Err(_) => break 'link,
                Ok(None) => break,
                Ok(Some(body)) => decode(&body)?,
            }
        }
        if frames.held() >= 4 + longest {
            return Err(format!("{} bytes held", frames.held()));
        }
    }
    Ok(())
}

fn decode(body: &[u8]) -> Result<(), String> {
    if let Ok(message) = FromGuest::decode(body) {
        same(body, &message.encode())?;
    }
    if let Ok(message) = FromHost::decode(body) {
        same(body, &message.encode())?;
    }
    Ok(())
}

/// Lines of answers to `cue_still`, or, where one is none, a piece made of its bytes, put together
/// as an app does: what comes of it is a whole picture no larger than there are, or nothing.
fn picture(data: &[u8]) -> Result<(), String> {
    let mut parts = StillParts::new(Some("0".repeat(32)));
    for line in data.split(|b| *b == b'\n').take(64) {
        let told = std::str::from_utf8(line).ok().and_then(told_piece);
        let piece = told.unwrap_or_else(|| made_piece(line));
        if let Some(bytes) = piece.bytes()
            && bytes.len() > STILL_PIECE_BYTES
        {
            return Err(format!("a piece of {} bytes", bytes.len()));
        }
        if let StillTaken::Whole(_, frame) = parts.take(&piece) {
            let (width, height) = frame.size();
            let whole = frame.rgba().len() == (width * height * 4) as usize;
            if !whole || width.max(height) > MAX_STILL_SIDE {
                return Err(format!("a picture of {width} x {height}"));
            }
            parts = StillParts::default();
        }
    }
    Ok(())
}

/// What became of the pictures [`fetched`] had put together.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fetched {
    /// Whole pictures of more than one piece.
    pub joined: usize,
    /// Pictures begun again as the file changed on the way.
    pub begun_again: usize,
}

/// A computer asks another for a picture of several pieces, and the bytes say what it answers each
/// time: the piece asked for, of this picture or of the one that took its place, or that piece
/// moved or damaged. A whole picture is one of the two, unless a byte of it was changed on the way.
pub fn fetched(data: &[u8]) -> Result<Fetched, String> {
    let at = |i: usize| data.get(i).copied().unwrap_or(0);
    // From one piece to six, and no byte of one is that of the other in its place.
    let picture = |digit: &str, mask: u8, height: u8| {
        let height = u32::from(height % 48) + 1;
        let pixels = (0..MAX_STILL_SIDE * height * 4).map(|i| (i % 251) as u8 ^ at(0) ^ mask);
        let frame = FirstFrame::new(MAX_STILL_SIDE, height, pixels.collect())?;
        Some((Still::new(digit.repeat(32), &frame)?, frame))
    };
    let (Some(first), Some(second)) = (picture("a", 0, at(1)), picture("b", 0xFF, at(2))) else {
        return Err("the pictures could not be made".into());
    };
    let mut parts = StillParts::default();
    let mut done = Fetched::default();
    let mut damaged = false;
    for step in data.iter().skip(3).take(64) {
        let before = parts.arrived();
        let Request::CueStill { have, from, .. } = parts.request(CueId(Default::default())) else {
            return Err("it asks for something else".into());
        };
        let (host, _) = if step & 1 == 0 { &first } else { &second };
        let mut piece = host.piece(have.as_deref(), from);
        match step >> 4 {
            1 => piece.from = piece.from.wrapping_add(STILL_PIECE_BYTES as u32),
            2 => piece.from = piece.from.wrapping_add(u32::from(*step)),
            3 => drop(piece.pixels.pop()),
            4 => piece.pixels.clear(),
            5 => piece.height = piece.height.wrapping_add(1),
            6 if !piece.pixels.is_empty() => {
                piece.pixels.replace_range(..1, "A");
                damaged = true;
            }
            _ => {}
        }
        match parts.take(&piece) {
            StillTaken::Whole(id, frame) => {
                let known = [&first, &second].into_iter().find(|(s, _)| s.id() == id);
                let same = known.is_some_and(|(_, whole)| *whole == frame);
                if !same && !damaged {
                    return Err(format!("another picture was made of {id}"));
                }
                done.joined += usize::from(before > 0);
                (parts, damaged) = (StillParts::new(Some(id)), false);
            }
            StillTaken::More => {
                let now = parts.arrived();
                done.begun_again += usize::from(before > 0 && now <= before);
            }
            StillTaken::Same => {}
            StillTaken::Nothing => (parts, damaged) = (StillParts::default(), false),
        }
    }
    Ok(done)
}

/// The piece a computer's answer holds, once it has passed the filter for guests.
fn told_piece(line: &str) -> Option<StillPiece> {
    match guest_message(decode_server(line).ok()?)? {
        ServerMessage::Result {
            outcome: Outcome::Ok(ok),
            ..
        } => match ok.data? {
            ResultData::CueStill(piece) => Some(*piece),
            _ => None,
        },
        _ => None,
    }
}

/// A piece of a small picture, near to being sound: its sides, place and name from the first
/// bytes, the rest as its text.
fn made_piece(line: &[u8]) -> StillPiece {
    let at = |i: usize| line.get(i).copied().unwrap_or(0);
    StillPiece {
        still: char::from(at(0)).to_string().repeat(32),
        width: u32::from(at(1) % 4),
        height: u32::from(at(2) % 4),
        from: u32::from(at(3) % 3) * 12_000 + u32::from(at(3) / 128),
        pixels: String::from_utf8_lossy(line.get(4..).unwrap_or_default()).into_owned(),
    }
}

/// What is understood of a message about shared shows is the same when it is said again, and its
/// names are fit to be shown.
fn announced(data: &[u8]) -> Result<(), String> {
    let Some(Packet::Says(said)) = read_announcement(data) else {
        return Ok(());
    };
    if [&said.name, &said.computer]
        .iter()
        .any(|n| n.is_empty() || n.len() > 200 || n.contains(char::is_control))
    {
        return Err(format!("{said:?} is not fit to be shown"));
    }
    let again = read_announcement(&write_announcement(&said, std::net::Ipv4Addr::LOCALHOST));
    if again == Some(Packet::Says(said.clone())) {
        Ok(())
    } else {
        Err(format!("{said:?} was said again as {again:?}"))
    }
}

fn same(body: &[u8], frame: &[u8]) -> Result<(), String> {
    if frame.get(4..) == Some(body) {
        Ok(())
    } else {
        Err(format!("{body:?} was encoded as {frame:?}"))
    }
}
