// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine <-> UI protocol: message types, the codec and the version.
//! These types are the single source of truth; `docs/protocol.md` is the spec and
//! `engine/fixtures/protocol/` holds one golden JSON file per message, which the Swift app
//! decodes too. No sockets or threads here: the server is the binary's.
//!
//! Compatibility rules (`docs/protocol.md`): unknown **fields** are ignored, so a newer peer may add
//! optional fields without a version bump; unknown message **types** are an error
//! ([`ProtocolError::UnknownType`]); removing or re-typing a field, or changing what one means,
//! bumps [`PROTOCOL_VERSION`]. Times are seconds (f64), never samples.

mod client;
mod known;
mod server;
mod wire;

pub use client::*;
pub use known::*;
pub use server::*;
pub use wire::*;

use serde::{Deserialize, Serialize};

/// The most cues of one person's selection the others are shown.
pub const MAX_SHOWN_SELECTION: usize = 200;

/// Version a peer sends in `hello` and the engine answers in `welcome`. The engine accepts a
/// client only on an equal version.
/// 2: connections bind to one of several open workspaces.
/// 3: the key map lost `playhead_next` and `playhead_previous` (show-file format 6).
/// 6: `go`, `go_from`, `start` and `preview` carry `audition`; an engine that ignored it would
/// start the cue in the show.
/// 7: a new computer waits until it is let in (`join_waiting`, `answer_guest`).
/// 8: a guest asks for the picture of a cue's file (`cue_still`); a GO says what its operator saw
/// (`go_seen`), for which each change of a playhead has a number (`rev`); `set_guest_rights` names
/// only the rights it changes.
/// 9: a join code is eight digits; a window on another computer's show may take fewer rights than it
/// was given (`set_remote_rights`).
pub const PROTOCOL_VERSION: u32 = 9;

/// Longest frame the engine reads from a client. Commands and requests are small; a big paste is
/// well under this. Decoding buffers a frame several times over, so the limit bounds the memory
/// a local process can make the engine use.
pub const MAX_CLIENT_FRAME_BYTES: usize = 1024 * 1024;

/// Longest first frame (`hello`), checked before the token is. The server applies it to the first
/// frame of a connection with [`decode_hello`].
pub const MAX_HELLO_FRAME_BYTES: usize = 4096;

/// Longest frame a client reads from the engine (a snapshot of a big show is a few MiB).
pub const MAX_SERVER_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Client-chosen id that ties a `result` to the message that asked. Unique per connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

/// An open workspace of the engine (a "doc"). Handed out in open order from 0 and never reused in
/// one engine run, so a late message about a closed doc can never be taken for another's. A
/// connection binds to one with `hello { workspace }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DocId(pub u64);

impl std::fmt::Display for DocId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("frame of {len} bytes is over the {limit}-byte limit")]
    TooLarge { len: usize, limit: usize },
    /// Not JSON, wrong field types, missing fields, or an unknown variant *inside* a known
    /// message (a transport action or request kind the receiver does not know).
    #[error("not valid protocol JSON: {0}")]
    Malformed(String),
    /// Also returned for a `type` that is not a string.
    #[error("message has no \"type\" string")]
    MissingType,
    /// The envelope's `type` is not a message type of this direction.
    #[error("unknown message type \"{0}\"")]
    UnknownType(String),
    #[error("{field} must be a finite number")]
    NonFinite { field: &'static str },
    #[error("{field} is out of range")]
    OutOfRange { field: &'static str },
    /// A file path the engine is to open or write must be absolute: a relative one would
    /// resolve against the engine's own working directory.
    #[error("{field} must be an absolute path")]
    NotAbsolute { field: &'static str },
    #[error("could not encode: {0}")]
    Encode(String),
}

/// `value` must be finite and not negative.
pub(crate) fn non_negative(field: &'static str, value: f64) -> Result<(), ProtocolError> {
    if !value.is_finite() {
        Err(ProtocolError::NonFinite { field })
    } else if value < 0.0 {
        Err(ProtocolError::OutOfRange { field })
    } else {
        Ok(())
    }
}

/// Reads a frame as `T`. The size limit is checked first, on the bytes, so an oversized frame
/// costs nothing. Never panics: JSON deeper than serde_json's recursion limit is an error too.
pub(crate) fn decode<T: serde::de::DeserializeOwned>(
    text: &str,
    known: &[&str],
    limit: usize,
) -> Result<T, ProtocolError> {
    if text.len() > limit {
        return Err(ProtocolError::TooLarge {
            len: text.len(),
            limit,
        });
    }
    // Peek at the envelope without building a tree: other fields are skipped, not stored.
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "type")]
        kind: Option<serde_json::Value>,
    }
    let envelope: Envelope =
        serde_json::from_str(text).map_err(|e| ProtocolError::Malformed(e.to_string()))?;
    match envelope.kind.as_ref().and_then(serde_json::Value::as_str) {
        None => return Err(ProtocolError::MissingType),
        Some(t) if !known.contains(&t) => return Err(ProtocolError::UnknownType(t.to_owned())),
        Some(_) => {}
    }
    serde_json::from_str(text).map_err(|e| ProtocolError::Malformed(e.to_string()))
}

/// Compact JSON for the wire.
pub(crate) fn encode<T: Serialize>(message: &T, limit: usize) -> Result<String, ProtocolError> {
    let text = serde_json::to_string(message).map_err(|e| ProtocolError::Encode(e.to_string()))?;
    if text.len() > limit {
        return Err(ProtocolError::TooLarge {
            len: text.len(),
            limit,
        });
    }
    Ok(text)
}

/// Pretty JSON with a trailing newline, as the golden fixtures are stored. Keys come out in the
/// types' declaration order, so the files are stable.
pub(crate) fn encode_pretty<T: Serialize>(message: &T) -> Result<String, ProtocolError> {
    let mut text =
        serde_json::to_string_pretty(message).map_err(|e| ProtocolError::Encode(e.to_string()))?;
    text.push('\n');
    Ok(text)
}
