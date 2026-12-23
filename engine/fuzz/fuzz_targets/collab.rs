// SPDX-License-Identifier: GPL-3.0-or-later

//! The collaboration link (both directions): arbitrary bytes read and decoded as either end
//! reads them, a typed code and a key file. The body is shared with the engine's `fuzz_protocol`
//! test.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../src/collab_input.rs"]
mod collab_input;

fuzz_target!(|data: &[u8]| {
    if let Err(e) = collab_input::run(data) {
        panic!("{e}");
    }
});
