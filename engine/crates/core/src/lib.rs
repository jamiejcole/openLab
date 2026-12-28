// SPDX-License-Identifier: GPL-3.0-or-later

//! openLab core: workspace model, cue engine and protocol types.
//!
//! Pure logic only: no I/O, threads or clocks. Time is passed in by the caller.

#![forbid(unsafe_code)]

mod audition;
mod backup;
mod cart;
mod changes;
mod collab;
mod command;
mod command_model;
mod command_prepare;
mod cue;
mod cue_engine;
mod cue_index;
mod edit_cost;
mod effects;
mod fade_curve;
mod fade_path;
mod file_names;
pub mod first_frame;
mod histories;
mod history;
mod limits;
mod list_settings;
mod media_copy;
mod media_path;
mod mic;
mod midi;
mod model;
mod network;
mod network_send;
mod network_text;
mod new_cue;
mod osc_access;
mod osc_controls;
mod picture;
mod playback_rate;
pub mod protocol;
mod qlab;
mod rate_line;
mod recovery;
mod relink;
mod settings;
mod show_file;
mod show_files;
pub mod stage_link;
mod step_name;
mod still;
mod template_name;
mod timecode;
mod timecode_follow;
mod timecode_sync;
mod tree;
mod validate;
mod video;
mod video_blend;
mod video_geometry;
pub mod video_probe;
mod video_sound;
mod video_text;
mod video_timing;
mod video_warp;
mod wall_clock;
mod weight;

pub use audition::*;
pub use backup::*;
pub use cart::*;
pub use changes::*;
pub use collab::*;
pub use command::*;
pub use command_model::{
    HotkeyClash, InputPatchProperty, MidiPatchProperty, NetworkPatchProperty, OscRightsTarget,
    PatchPlace, PatchProperty, TransportKey, WorkspaceSetting,
};
pub use command_prepare::MediaPaths;
pub use cue::*;
pub use cue_engine::*;
pub use cue_index::*;
pub use edit_cost::*;
pub use effects::*;
pub use fade_curve::*;
pub use fade_path::*;
pub use file_names::*;
pub use histories::*;
pub use history::*;
pub use list_settings::*;
pub use media_copy::*;
pub use media_path::*;
pub use mic::*;
pub use midi::*;
pub use model::*;
pub use network::*;
pub use network_send::*;
pub use network_text::*;
pub use new_cue::*;
pub use osc_access::*;
pub use osc_controls::*;
pub use picture::*;
pub use playback_rate::{FadeRate, MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE, Playback, rate_ok};
pub use qlab::*;
pub use rate_line::{Glide, RateLine, RateWarp};
pub use recovery::*;
pub use relink::*;
pub use settings::*;
pub use show_file::*;
pub use show_files::*;
pub use step_name::*;
pub use still::*;
pub use template_name::*;
pub use timecode::*;
pub use timecode_follow::*;
pub use timecode_sync::*;
pub use tree::descendants;
pub use validate::*;
pub use video::*;
pub use video_blend::*;
pub use video_geometry::*;
pub use video_sound::*;
pub use video_text::*;
pub use video_timing::*;
pub use video_warp::*;
pub use wall_clock::*;
pub use weight::*;

/// Crate version, as set in the workspace manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
