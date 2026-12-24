// SPDX-License-Identifier: GPL-3.0-or-later

//! openLab's own audio effects: an equaliser, a compressor with a limiter, a delay and a reverb, run
//! one after another by a [`Chain`]. Only the signal processing is here; nothing in this module
//! knows about voices, cues or the mixer.
//!
//! A chain is built off the audio thread ([`Chain::new`] is the only thing that allocates) and then
//! moved to it. Every value goes through its parameter's range on the way in, so no setting can make
//! an effect unstable.

mod chain;
mod delay;
mod dynamics;
mod eq;
mod filter;
mod line;
mod params;
mod reverb;
mod smoothing;

#[cfg(test)]
pub(crate) use chain::Sabotage;
pub use chain::{
    BuildError, Chain, ChainState, MAX_CHANNELS, MAX_EFFECTS, MAX_LINE_BYTES, MAX_TAIL_SECONDS,
    OUTPUT_LIMIT,
};
pub use params::{EffectKind, EffectSpec, ParamSpec};
pub use smoothing::TICK_FRAMES;

/// `n` copies of `value`, or an error when there is no memory for them.
fn filled<T: Clone>(n: usize, value: T) -> Result<Vec<T>, BuildError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| BuildError::OutOfMemory)?;
    v.resize(n, value);
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_that_is_not_there_is_an_error() {
        assert_eq!(filled(usize::MAX, 0.0f32), Err(BuildError::OutOfMemory));
    }
}
