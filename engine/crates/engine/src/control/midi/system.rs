// SPDX-License-Identifier: GPL-3.0-or-later

//! The machine's MIDI devices on Windows (WinMM) and Linux (ALSA), through midir. macOS has its
//! own backend.

use std::time::Duration;

use midir::{Ignore, MidiInput, MidiOutput, MidiOutputConnection};

use super::io::{Backend, InputSink, OutputPort};

const CLIENT: &str = "openLab";

/// The lists are read through a new midir handle each time. On WinMM that holds nothing (the
/// lists are read from the system as they stand); on ALSA it is a sequencer client closed when
/// it drops. Neither keeps anything past the call.
pub(crate) struct SystemMidi;

impl Backend for SystemMidi {
    fn ports(&mut self) -> Result<(Vec<String>, Vec<String>), String> {
        let input = MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
        let inputs = input
            .ports()
            .iter()
            .filter_map(|p| input.port_name(p).ok())
            .collect();
        let output = MidiOutput::new(CLIENT).map_err(|e| e.to_string())?;
        let outputs = output
            .ports()
            .iter()
            .filter_map(|p| output.port_name(p).ok())
            .collect();
        Ok((inputs, outputs))
    }

    fn open_input(&mut self, name: &str, sink: InputSink) -> Result<Box<dyn Send>, String> {
        let mut open = Vec::new();
        let count = MidiInput::new(CLIENT)
            .map_err(|e| e.to_string())?
            .ports()
            .len();
        // Every port of that name (two of the same interface): each needs a client of its own,
        // since connecting consumes it.
        for index in 0..count {
            let mut input = MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
            input.ignore(Ignore::TimeAndActiveSense);
            let ports = input.ports();
            let Some(port) = ports.get(index) else {
                break;
            };
            if input.port_name(port).ok().as_deref() != Some(name) {
                continue;
            }
            let sink = sink.clone();
            let conn = input
                .connect(
                    port,
                    "openLab input",
                    move |_, bytes, _| sink.receive(bytes),
                    (),
                )
                .map_err(|e| e.to_string())?;
            open.push(conn);
        }
        if open.is_empty() {
            return Err("it is no longer listed".to_owned());
        }
        Ok(Box::new(open))
    }

    fn open_output(&mut self, name: &str) -> Result<Box<dyn OutputPort>, String> {
        let output = MidiOutput::new(CLIENT).map_err(|e| e.to_string())?;
        let port = output
            .ports()
            .into_iter()
            .find(|p| output.port_name(p).ok().as_deref() == Some(name))
            .ok_or_else(|| "it is not connected".to_owned())?;
        let conn = output
            .connect(&port, "openLab output")
            .map_err(|e| e.to_string())?;
        Ok(Box::new(conn))
    }

    fn poll_every(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}

impl OutputPort for MidiOutputConnection {
    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        MidiOutputConnection::send(self, bytes).map_err(|e| e.to_string())
    }
}
