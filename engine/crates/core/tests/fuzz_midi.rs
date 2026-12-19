// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The MIDI fuzz target's body, run on stable in the normal suite: the seed packets in
//! `fuzz/midi-seeds`, mutations of them, noise, and packets of repeated or endless SysEx must pass. The
//! libFuzzer target (`make fuzz`) goes much further.

#[path = "../../../fuzz/src/midi_input.rs"]
mod midi_input;

use std::fs;
use std::path::Path;

use proptest::prelude::*;

fn seeds() -> Vec<Vec<u8>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/midi-seeds");
    let mut paths: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    assert!(paths.len() >= 3, "seeds missing in {}", dir.display());
    paths.iter().map(|p| fs::read(p).unwrap()).collect()
}

#[test]
fn every_seed_passes() {
    for seed in seeds() {
        midi_input::run(&seed).unwrap();
    }
}

#[test]
fn degenerate_inputs_pass() {
    let mut endless = vec![0xF0];
    endless.extend(std::iter::repeat_n(0x11, 100_000));
    let mut many = Vec::new();
    for _ in 0..5_000 {
        many.extend_from_slice(&[0x90, 0x3c, 0x7f]);
    }
    for input in [
        &b""[..],
        &[0xf0],
        &[0xf0, 0xf7],
        &[0xf0, 0x7f, 0x7f, 0x02],
        &[0xff, 0xfe, 0x00, 0xf8],
        &[0xf0; 5_000],
        &[0xf7; 100],
        &[0x80; 1_000],
        &endless,
        &many,
    ] {
        midi_input::run(input).unwrap();
    }
}

fn mutated() -> impl Strategy<Value = Vec<u8>> {
    let pool = seeds();
    let n = pool.len();
    (
        0..n,
        proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..8),
    )
        .prop_map(move |(pick, edits)| {
            let mut data = pool.get(pick).cloned().unwrap_or_default();
            for (at, byte) in edits {
                if !data.is_empty() {
                    let i = at.index(data.len());
                    if let Some(slot) = data.get_mut(i) {
                        *slot = byte;
                    }
                }
            }
            data
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn mutated_seeds_pass(data in mutated()) {
        if let Err(e) = midi_input::run(&data) {
            return Err(TestCaseError::fail(e));
        }
    }

    #[test]
    fn noise_passes(data in proptest::collection::vec(any::<u8>(), 0..512)) {
        if let Err(e) = midi_input::run(&data) {
            return Err(TestCaseError::fail(e));
        }
    }
}
