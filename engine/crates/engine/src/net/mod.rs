// SPDX-License-Identifier: GPL-3.0-or-later

//! The network layer: a tokio runtime with two threads that serves the
//! UI protocol over WebSocket on `127.0.0.1`, and the collaboration link ([`collab`]) on a
//! thread of its own. It talks to the control thread
//! only through the control inbox (`Inbox::Client`, one reply channel per connection; `Inbox::Log`)
//! and the outbound broadcast channel; it never touches the workspace.

pub mod collab;
mod gated;
mod hub;
pub use hub::TapSlot;
mod liveness;
mod order;
mod osc;
mod osc_mirror;
mod own_addresses;
mod refusals;
mod relaunch;
mod stopping;
mod token;
mod ws;

#[cfg(feature = "test-support")]
pub use osc::Behind;
pub(crate) use osc::access_changed;
pub use osc::{
    HELD_FRAME_COST, MAX_HELD_BYTES_PER_PEER, MAX_HELD_INPUTS, MAX_OSC_LOG_BATCHES_WAITING,
    Members, OscConfig, OscListenerStats, OscPorts, OscServer, OscState, TAP_QUEUE, WorkspacePorts,
};
pub(crate) use osc_mirror::access_in_force;
/// OSC's copy of a show, for a test that asks it as the listeners do.
#[cfg(feature = "test-support")]
pub use osc_mirror::{Followed, Mirror, MirrorShow, PlaylistCurrents};
pub use own_addresses::OwnAddresses;
pub(crate) use own_addresses::OwnCopy;
pub use relaunch::{AppProcess, ProcessNameFn, Relaunch, RelaunchFn};
pub use stopping::Stopping;
pub use token::{constant_time_eq, generate_token};
pub use ws::{ServerConfig, WsServer};

/// What a client message asks for, for the show log: `transport go`, `request save`, `command`.
/// From the wire form, so new messages and actions need no change here.
pub(crate) fn describe(message: &openlab_core::protocol::ClientMessage) -> String {
    let value = serde_json::to_value(message).unwrap_or_default();
    let field = |v: &serde_json::Value, key: &str| {
        v.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let mut text = field(&value, "type").unwrap_or_else(|| "message".to_owned());
    // The tagged payload of a transport action or a request.
    let inner = value.get("action").or_else(|| value.get("request"));
    if let Some(name) = inner.and_then(|v| field(v, "type")) {
        text.push(' ');
        text.push_str(&name);
    }
    text
}

/// A transport action over OSC as the show log tells of it: what it is, and which workspace it was for.
pub(crate) fn osc_trigger(
    message: &openlab_core::protocol::ClientMessage,
    workspace: &str,
    doc: openlab_core::protocol::DocId,
) -> String {
    format!("{}, workspace {workspace:?} (doc {doc})", describe(message))
}

/// Why the server could not start.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("no randomness for the session token: {0}")]
    Entropy(String),
    #[error("could not start the network runtime: {0}")]
    Runtime(std::io::Error),
    #[error("could not listen on 127.0.0.1: {0}")]
    Bind(std::io::Error),
}
