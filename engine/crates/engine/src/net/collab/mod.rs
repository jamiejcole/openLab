// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration's link: TLS 1.3 between two engines, by which a second computer joins a show
//! over the network. This module admits a computer and keeps the link alive; no show message
//! crosses it yet.
//!
//! `keys`: this computer's key pair, the one-time code and the proofs. `wire`: the messages.

mod keys;
mod wire;

pub use keys::{Identity, IdentityError, JoinCode, KeyFile, PeerKey, Proof};
pub use wire::{
    Bye, Frames, FromGuest, FromHost, Hello, MAX_FRAME_BYTES, MAX_NAME_BYTES, MAX_VERSION_BYTES,
    Refusal, WireError,
};
