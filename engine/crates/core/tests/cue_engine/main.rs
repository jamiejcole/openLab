// SPDX-License-Identifier: GPL-3.0-or-later

//! One test binary for the cue_engine tests (one link step instead of 16); each file is a module.

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/heap.rs"]
mod heap;

mod basics;
mod basics_triggers;
mod behind;
mod broken;
mod cleanups;
mod control;
mod fade;
mod group_playhead_follow;
mod groups;
mod incremental;
mod length;
mod list_targets;
mod live_levels;
mod mic;
mod midi;
mod network;
mod preview;
mod preview_devamp_hotkey;
mod scrub;
mod second_trigger;
mod seek;
mod timers;
mod transport;
mod video;
mod wall_clock;
