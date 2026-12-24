// SPDX-License-Identifier: GPL-3.0-or-later

//! The collaboration link's fuzz body: arbitrary bytes as what a stranger may send inside the
//! TLS session, either way round, as what the network says of shared shows, as the pieces of a
//! cue's picture, and what a damaged key file may hold. Never a panic, never more held than a frame and one read, and what decodes encodes
//! back to itself. Shared with the engine's `fuzz_protocol` test.

use openlab_core::protocol::{Outcome, ResultData, ServerMessage, decode_server};
use openlab_core::{MAX_STILL_SIDE, StillParts, StillPiece, StillTaken, guest_message};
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
            && bytes.len() > openlab_core::STILL_PIECE_BYTES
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
