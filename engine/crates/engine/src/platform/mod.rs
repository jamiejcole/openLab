// SPDX-License-Identifier: GPL-3.0-or-later

//! What differs per operating system: shutdown signals, a forced exit, sleep
//! prevention, a thread's priority and relaunching the app. Each part has a version for macOS and a fallback that does
//! nothing (and says so) elsewhere, so the engine builds and runs on every platform.

pub mod exit;
pub mod local_time;
pub mod power;
pub mod priority;
pub mod relaunch;
pub mod signals;
pub mod spawn;
