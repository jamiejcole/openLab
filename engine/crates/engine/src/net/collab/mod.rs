// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration's link: TLS 1.3 between two engines, by which a second computer joins a show
//! over the network.
//!
//! `keys`: this computer's key pair, the one-time code and the proofs. `wire`: the messages.
//! `link`: TLS and the joining side. `wires`: an accepted link in both directions at once.
//! `listener`: the show computer's side. `door`: what strangers may cost it. `share`: a guest at
//! a show here. `broadcasts`: what its show's clients are sent, for guests.
//! `addresses`: what is typed on a computer that joins. `find`: announcing shared shows on the
//! local network, and finding others'.
//! `relay`: shows on other computers, joined from here. `peer`: the show computer as heard there.
//! `outbox`: what is asked of it. `copy`: its show, as it is known here.

mod addresses;
mod broadcasts;
mod copy;
mod door;
mod find;
mod guesses;
mod keys;
mod link;
mod listener;
mod outbox;
mod peer;
mod relay;
mod share;
#[cfg(test)]
mod testing;
mod wire;
mod wires;

pub use broadcasts::{Broadcasts, Subscription};
pub use door::{HandshakeRates, Rate};
pub use find::{Finder, Lan, Packet, read_announcement, write_announcement};
pub use keys::{Identity, IdentityError, KeyFile, Proof};
pub use link::{Credential, Ended, HostInfo, JoinError, Joined, Link, connect};
pub use listener::{Admission, Connected, HostState, Listener, ListenerConfig, People, STOP_WAIT};
pub use relay::RelayConfig;
pub(super) use relay::{Relay, ShowHandle, Wanted};
pub use share::Shows;
pub use wire::{
    Bye, End, Frames, FromGuest, FromHost, Hello, MAX_FRAME_BYTES, MAX_PART_FRAME_BYTES,
    MAX_VERSION_BYTES, Refusal, Stream, WireError, shown_computer_name,
};
