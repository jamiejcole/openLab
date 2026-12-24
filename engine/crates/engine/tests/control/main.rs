// SPDX-License-Identifier: GPL-3.0-or-later

//! One test binary for the control tests (one link step instead of 21); each file is a module.

#[path = "../common/mod.rs"]
mod common;
#[path = "../../../core/tests/common/qlab_archive.rs"]
mod qlab_archive;
#[path = "../show/mod.rs"]
mod show;

mod audition_pictures;
mod auditions;
mod carts;
mod default_mapping;
mod devices;
mod docs;
mod feedback;
mod guests;
mod list_targets;
mod live_levels;
mod media;
mod media_durations;
mod media_paths;
mod mic;
mod midi;
mod model;
mod model_edits;
mod multi_docs;
mod network;
mod order;
mod output_effects;
mod patch_mapping;
mod patch_routing;
mod playback_rate;
mod preshow;
mod progress;
mod protocol;
mod real_audio;
mod seek;
mod shutdown;
mod stops;
mod templates;
mod timecode;
mod timecode_in;
mod timing;
mod undo_active;
mod video_effects;
mod wall_clock;
mod watch;
mod wide_media;
