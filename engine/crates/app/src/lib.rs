// SPDX-License-Identifier: GPL-3.0-or-later

//! The openLab app for Windows: the workspace window, cue list, inspector and settings over the
//! engine's local WebSocket. It also builds and runs on macOS, for developing and testing it.
//!
//! Layers, each using only those before it:
//! - [`processes`]: finds, starts and ends the engine process. No UI, no sockets.
//! - [`supervisor`]: decides when to do so, from what the app connection reports.
//! - [`session`]: the sockets, the token and reconnecting, with the supervisor, on one thread.
//! - [`store`]: one workspace as its snapshot and changes build it. Pure.
//! - [`client`]: the open workspaces, requests and their answers, and taking workspaces up again
//!   after an engine restart. What the UI reads and sends through.
//! - [`ui`]: draws it.
//!
//! Beside them: [`collab`] (what may be done in another computer's show), [`cues`], [`rows`] and [`times`] (what the list shows and what edits it makes,
//! pure), [`updates`] (whether a newer version is out), [`prefs`] (what this computer remembers) and [`instance`] (one app at a time).

pub mod addresses;
pub mod applog;
pub mod client;
pub mod collab;
pub mod cues;
pub mod effects;
pub mod fade_path;
pub mod folder_drop;
pub mod geometry;
#[cfg(test)]
mod go_rule_tests;
pub mod instance;
pub mod levels;
pub mod lists;
/// The engine's own: the computer's offset from UTC, which std does not give.
#[path = "../../engine/src/platform/local_time.rs"]
pub mod local_time;
pub mod message;
pub mod notes_keeper;
pub mod paste;
pub mod prefs;
mod press;
pub mod processes;
mod reattach;
pub mod recent_check;
pub mod rows;
pub mod session;
pub mod slices;
pub mod store;
pub mod strings;
pub mod styled;
pub mod supervisor;
pub mod timecode;
pub mod times;
pub mod ui;
pub mod updates;
