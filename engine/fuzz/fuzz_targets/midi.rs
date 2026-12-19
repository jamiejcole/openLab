// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI input (QA-04): arbitrary bytes read as a device packet and as SysEx text. Never a panic,
//! the event cap holds, and what is read re-encodes to itself. The body is shared with
//! openlab-core's `fuzz_midi` test.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../src/midi_input.rs"]
mod midi_input;

fuzz_target!(|data: &[u8]| {
    if let Err(e) = midi_input::run(data) {
        panic!("{e}");
    }
});
