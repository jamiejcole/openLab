// SPDX-License-Identifier: GPL-3.0-or-later

//! The collaboration link's fuzz body: arbitrary bytes as what a stranger may send inside the
//! TLS session, either way round, as what the network says of shared shows, and what a damaged key
//! file may hold. Never a panic, never more held than a frame and one read, and what decodes encodes
//! back to itself. Shared with the engine's `fuzz_protocol` test.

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
