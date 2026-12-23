// SPDX-License-Identifier: GPL-3.0-or-later

//! The collaboration link's fuzz body: arbitrary bytes as what a stranger may send inside the
//! TLS session, either way round, what a user may type as a code, and what a damaged key file
//! may hold. Never a panic, never more held than a frame and one read, and what decodes encodes
//! back to itself. Shared with the engine's `fuzz_protocol` test.

use openlab_engine::net::collab::{
    Frames, FromGuest, FromHost, Identity, JoinCode, MAX_FRAME_BYTES, PeerKey,
};

pub fn run(data: &[u8]) -> Result<(), String> {
    // The length of the pieces the bytes arrive in.
    let piece = usize::from(data.first().copied().unwrap_or(0)) + 1;
    let mut frames = Frames::default();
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
        if frames.held() >= 4 + MAX_FRAME_BYTES {
            return Err(format!("{} bytes held", frames.held()));
        }
    }
    decode(data)?;
    if let Ok(typed) = std::str::from_utf8(data) {
        if let Some(code) = JoinCode::parse(typed)
            && JoinCode::parse(&code.shown()) != Some(code)
        {
            return Err("a code does not read back as it is shown".into());
        }
        if let Some(key) = PeerKey::parse(typed)
            && key.to_string() != typed.to_ascii_lowercase()
        {
            return Err("a key does not read back".into());
        }
    }
    let _ = Identity::from_pkcs8(data.to_vec());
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

fn same(body: &[u8], frame: &[u8]) -> Result<(), String> {
    if frame.get(4..) == Some(body) {
        Ok(())
    } else {
        Err(format!("{body:?} was encoded as {frame:?}"))
    }
}
