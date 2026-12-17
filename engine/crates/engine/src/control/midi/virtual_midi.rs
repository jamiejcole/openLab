// SPDX-License-Identifier: GPL-3.0-or-later

//! Virtual MIDI devices for the engine's tests (test support only, never in a release build):
//! a test plugs and unplugs devices, plays bytes into an input, and reads what each output was
//! sent, with the engine's MIDI thread and control loop working as they do on real devices.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::io::{Backend, InputSink, OutputPort, Rescanner};

#[derive(Default)]
struct State {
    inputs: Vec<String>,
    outputs: Vec<String>,
    /// Open inputs: the device, the open's number, where its bytes go.
    sinks: Vec<(String, u64, InputSink)>,
    next_sink: u64,
    /// Every message sent, in order: the device and the bytes.
    sent: Vec<(String, Vec<u8>)>,
    rescanner: Option<Rescanner>,
}

/// The virtual devices; clones share them.
#[derive(Clone, Default)]
pub struct VirtualMidi(Arc<Mutex<State>>);

impl std::fmt::Debug for VirtualMidi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.state();
        f.debug_struct("VirtualMidi")
            .field("inputs", &s.inputs)
            .field("outputs", &s.outputs)
            .finish_non_exhaustive()
    }
}

impl VirtualMidi {
    /// Devices `inputs` and `outputs` listed from the start.
    pub fn with(inputs: &[&str], outputs: &[&str]) -> Self {
        let midi = Self::default();
        {
            let mut s = midi.state();
            s.inputs = inputs.iter().map(|&n| n.to_owned()).collect();
            s.outputs = outputs.iter().map(|&n| n.to_owned()).collect();
        }
        midi
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn attach(&self, rescanner: Rescanner) {
        self.state().rescanner = Some(rescanner);
    }

    fn changed(&self) {
        if let Some(r) = &self.state().rescanner {
            r.rescan();
        }
    }

    /// An input device is plugged in (or comes back).
    pub fn plug_input(&self, name: &str) {
        self.state().inputs.push(name.to_owned());
        self.changed();
    }

    /// An output device is plugged in (or comes back).
    pub fn plug_output(&self, name: &str) {
        self.state().outputs.push(name.to_owned());
        self.changed();
    }

    /// A device of that name, input or output, is unplugged.
    pub fn unplug(&self, name: &str) {
        {
            let mut s = self.state();
            s.inputs.retain(|n| n != name);
            s.outputs.retain(|n| n != name);
        }
        self.changed();
    }

    /// Plays `bytes` (one packet) into every open input `device`, as its driver would: read on
    /// this thread and handed to the control loop's inbox. `false` when no input of that name is
    /// open.
    pub fn receive(&self, device: &str, bytes: &[u8]) -> bool {
        let sinks: Vec<InputSink> = self
            .state()
            .sinks
            .iter()
            .filter(|(name, _, _)| name == device)
            .map(|(_, _, sink)| sink.clone())
            .collect();
        for sink in &sinks {
            sink.receive(bytes);
        }
        !sinks.is_empty()
    }

    /// Whether an input of that name is open.
    pub fn input_open(&self, device: &str) -> bool {
        self.state().sinks.iter().any(|(name, _, _)| name == device)
    }

    /// The messages sent, as (device, bytes), and forgets them.
    pub fn take_sent(&self) -> Vec<(String, Vec<u8>)> {
        std::mem::take(&mut self.state().sent)
    }
}

struct OpenInput {
    midi: VirtualMidi,
    id: u64,
}

impl Drop for OpenInput {
    fn drop(&mut self) {
        self.midi.state().sinks.retain(|(_, id, _)| *id != self.id);
    }
}

struct VirtualPort {
    midi: VirtualMidi,
    device: String,
}

impl OutputPort for VirtualPort {
    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut s = self.midi.state();
        if !s.outputs.contains(&self.device) {
            return Err("the device is gone".to_owned());
        }
        s.sent.push((self.device.clone(), bytes.to_vec()));
        Ok(())
    }
}

impl Backend for VirtualMidi {
    fn ports(&mut self) -> Result<(Vec<String>, Vec<String>), String> {
        let s = self.state();
        Ok((s.inputs.clone(), s.outputs.clone()))
    }

    fn open_input(&mut self, name: &str, sink: InputSink) -> Result<Box<dyn Send>, String> {
        let mut s = self.state();
        if !s.inputs.iter().any(|n| n == name) {
            return Err("it is no longer listed".to_owned());
        }
        let id = s.next_sink;
        s.next_sink += 1;
        s.sinks.push((name.to_owned(), id, sink));
        drop(s);
        Ok(Box::new(OpenInput {
            midi: self.clone(),
            id,
        }))
    }

    fn open_output(&mut self, name: &str) -> Result<Box<dyn OutputPort>, String> {
        if !self.state().outputs.iter().any(|n| n == name) {
            return Err("it is not connected".to_owned());
        }
        Ok(Box::new(VirtualPort {
            midi: self.clone(),
            device: name.to_owned(),
        }))
    }

    fn poll_every(&self) -> Option<Duration> {
        None
    }
}
