// SPDX-License-Identifier: GPL-3.0-or-later

//! openLab audio: device layer, decoding, disk streaming, real-time mixer and offline render driver.

mod controller;
mod decode;
#[cfg(feature = "device")]
mod device;
pub mod effects;
mod fade_shape;
mod fuzzing;
mod gain;
mod guests;
mod input;
mod kept_file;
mod ltc;
mod ltc_read;
mod meter;
mod mixer;
mod mp4_check;
mod mp4_priming;
mod negotiate;
mod offline;
mod output;
mod pcm;
mod plan;
mod regular_file;
mod resample;
mod riff_check;
mod speed;
mod stream;
mod varispeed;
mod waveform;

pub use controller::{BatchTooLarge, MixerController};
pub use decode::{
    DEFAULT_PRELOAD_BUDGET, Fit, INDEX_SPACING, LiveSpec, MAX_MOVIE_SOUND_TRACKS, Media,
    MediaError, MediaInfo, MediaRead, MediaWarning, MovieSound, MovieTrack, Preloaded, Probed,
    SeekIndex, Seeking, WarningKind, preload, preload_within, probe, probe_media, probe_movie,
};
#[cfg(feature = "device")]
pub use device::{
    DeviceError, DeviceInfo, InputRequest, InputStream, MicAccess, MixerPending, OpenError,
    OpenErrorKind, OpenRequest, OutputStream, default_output_device_id, input_devices, mic_access,
    open_input, open_output, output_devices,
};
#[doc(hidden)]
pub use fade_shape::{FadeShape, MAX_SHAPE_KNOTS, SHAPE_KNOT, ShapeDomain, ShapeKind, ShapeSide};
pub use fuzzing::{fuzz_decode, fuzz_init};
pub use gain::{
    Curve, Fade, MAX_GAIN, MAX_GAIN_DB, RAMP_TOLERANCE, SILENCE_DB, db_to_linear, linear_to_db,
    ramp_value, sanitize_gain,
};
pub use guests::{
    GUEST_BUDGET_BYTES, GUEST_COMMANDS, GUEST_EFFECTS_BUDGET, GUEST_STREAMS, GUEST_TAPS,
    GUEST_VOICES,
};
pub use input::{
    INPUT_SCRATCH_FRAMES, InputHost, InputMonitor, InputReporter, InputSample, InputTaps,
    MAX_CALLBACK_FRAMES, MAX_CORRECTION, MAX_INPUT_CHANNELS, MAX_TAPS, Tap, TapError,
};
pub use kept_file::KeptFile;
pub use ltc::{LTC_LEVEL, LtcSignal, LtcSpec, frame_word};
pub use ltc_read::{LtcFrame, LtcReader, LtcTap};
pub use meter::XrunNotifier;
pub use mixer::{
    AdmittedEffects, COMMAND_CAPACITY, CommandKind, ConfigError, DisabledUnits, EFFECTS_BUDGET,
    EVENT_CAPACITY, EffectCommand, EffectEvent, EffectParam, EffectsRefused, Event, FAULT_LIMIT,
    FAULT_WINDOW, FadeEnvelope, FaultStage, FinishReason, GainTarget, MAX_BLOCK_FRAMES,
    MAX_CUE_OUTPUTS, MAX_OUTPUT_CHAINS, MAX_OUTPUT_CHANNELS, MAX_PATCHES, MAX_RAMP_SET,
    MAX_SAMPLE_RATE, MAX_VOICE_CHANNELS, Mixer, MixerConfig, OutputCommand, OutputPlace,
    OutputSide, PENDING_CAPACITY, PatchRamp, RejectReason, SLIP_EVERY, SLIP_LEAST_SEGMENT,
    SampleTime, ShapedRamp, VoiceEffects, VoiceId, VoiceStart, dezip_frames,
};
pub use negotiate::{
    BufferChoice, BufferRange, ConfigRange, Latency, NegotiateError, Negotiated, Request,
    SampleFormat, choose_output, negotiate, reopen_delay_ms,
};
pub use offline::OfflineRenderer;
pub use output::{
    CallbackTime, ClockAnchor, DeviceMonitor, ErrorReporter, HostError, HostLink, OutputHost,
    OutputSample, SCRATCH_FRAMES, StreamErrors, host_now_ns,
};
pub use plan::{
    MAX_SLICES, MIN_LOOP_MS, PlanError, Plays, Slice, StreamLink, check_loop_lengths,
    frames_at_rate, min_loop_frames, plan, plan_at_rate, rescale, slice_loops, total_frames,
};
#[cfg(unix)]
pub use regular_file::O_NONBLOCK;
pub use regular_file::{NotRegularFile, is_not_regular, open_regular};
pub use speed::{MAX_RATE, MIN_RATE, Speed};
pub use stream::{
    DEFAULT_BUFFER_MS, DEFAULT_CACHE_BUDGET_BYTES, DEFAULT_EXIT_BUDGET_BYTES, DEFAULT_EXIT_BYTES,
    DEFAULT_EXIT_MS, DEFAULT_LOOP_CACHE_BYTES, DEFAULT_MAX_STREAMS, DEFAULT_OPENERS,
    DEFAULT_STEP_FRAMES, DEFAULT_WORKERS, DiskStreamer, MAX_EXTRA_OPENERS, PreparedStream,
    StreamFor, StreamHandle, StreamRequest, StreamerConfig,
};
pub use varispeed::Gliding;

pub use waveform::{
    BASE_FRAMES, Level, MAX_PARTIAL_BUCKETS, MAX_PARTIALS, MAX_RANGE_BUCKETS, MIN_PARTIAL_FRAMES,
    PEAK_SCALE, Peak, Waveform, WaveformBuilder, WaveformError, WaveformPartial, WaveformResult,
    build_waveform, build_waveform_with,
};

/// Crate version, as set in the workspace manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// Serialises the lib tests that read `assert_no_alloc`'s process-wide violation counter, or raise it on
/// purpose (the fault-injection tests in `output`): a deliberate violation on one test thread would
/// otherwise fail another's "no violations" check. (The integration tests are separate processes; their
/// deliberate violation has its own binary, `tests/rt_guard.rs`.)
#[cfg(test)]
pub(crate) fn alloc_counter_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs `f` with allocation forbidden; any (de)allocation fails the test.
#[cfg(test)]
pub(crate) fn no_alloc_for_tests<T>(f: impl FnOnce() -> T) -> T {
    let _lock = alloc_counter_lock();
    let before = assert_no_alloc::violation_count();
    let r = assert_no_alloc::assert_no_alloc(f);
    assert_eq!(
        assert_no_alloc::violation_count(),
        before,
        "allocation on the real-time path"
    );
    r
}

/// The hang guard for tests that wait on a thread of their own (the engine's tests include this file too).
#[cfg(test)]
#[path = "../tests/common/spin.rs"]
pub(crate) mod spin;

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
