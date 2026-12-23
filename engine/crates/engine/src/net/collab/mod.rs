// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration's link: TLS 1.3 between two engines, by which a second computer joins a show
//! over the network. This module admits a computer and keeps the link alive; no show message
//! crosses it yet.
//!
//! `keys`: this computer's key pair, the one-time code and the proofs. `wire`: the messages.
//! `link`: TLS and the joining side. `listener`: the show computer's side. `door`: what
//! strangers may cost it.

mod door;
mod keys;
mod link;
mod listener;
mod wire;

pub use door::{HandshakeRates, Rate};
pub use keys::{Identity, IdentityError, KeyFile, Proof};
pub use link::{Credential, Ended, HostInfo, JoinError, Joined, Link, connect};
pub use listener::{Admission, Connected, HostState, Listener, ListenerConfig, People, STOP_WAIT};
pub use wire::{
    Bye, Frames, FromGuest, FromHost, Hello, MAX_FRAME_BYTES, MAX_VERSION_BYTES, Refusal, WireError,
};
