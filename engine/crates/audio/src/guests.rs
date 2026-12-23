// SPDX-License-Identifier: GPL-3.0-or-later

//! What is set aside for guests: voices that must cost the others nothing (cues tried beside a
//! running show). Everything limited has a part of its own for them, on top of what its
//! configuration names, so what is left for the rest does not depend on them, nor theirs on it. A
//! guest that finds its part full is refused.

/// Voices of a mixer's pool for guests ([`crate::VoiceStart::guest`]), besides
/// [`crate::MixerConfig::max_voices`].
pub const GUEST_VOICES: usize = 32;
/// Streams open at once for guests ([`crate::StreamFor::Guest`]), besides
/// [`crate::StreamerConfig::max_streams`].
pub const GUEST_STREAMS: usize = 32;
/// Taps of one input stream for guests, besides [`crate::MAX_TAPS`].
pub const GUEST_TAPS: usize = 32;
/// Commands sent with [`crate::MixerController::send_guest_batch`] that one mixer holds and has
/// not applied yet, besides [`crate::COMMAND_CAPACITY`] and [`crate::PENDING_CAPACITY`]; the rest
/// wait on the control thread.
pub const GUEST_COMMANDS: usize = 256;
/// What the effects of guests' voices may cost together at most, out of what the others leave free
/// of [`crate::EFFECTS_BUDGET`], which never counts them: a block has no time for both in full. It
/// is four stereo chains of an equaliser, a compressor and a reverb at 48 kHz.
pub const GUEST_EFFECTS_BUDGET: u64 = 60_000;
/// Bytes the loop caches of guests' streams hold together, and the same for their loop exits.
pub const GUEST_BUDGET_BYTES: usize = 32 << 20;
