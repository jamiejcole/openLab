// SPDX-License-Identifier: GPL-3.0-or-later

//! The machine's MIDI devices on macOS, through CoreMIDI. CoreMIDI tells a process of devices
//! that come and go only through the run loop of the thread that made the process's first client,
//! so the MIDI thread makes one client at its start, keeps it for its life and runs its run loop
//! between jobs ([`Backend::pump`]); without that a device plugged in after start, or one that
//! comes back, is never listed. The same client lists the devices, holds an input port per source
//! and the one output port, so nothing is made per look, per open or per send (CoreMIDI frees a
//! client only when the process ends).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use coremidi::{
    Client, Destination, Destinations, InputPort, OSStatus, PacketBuffer, PacketList, Source,
    Sources,
};

use super::io::{Backend, InputSink, OutputPort};

const CLIENT: &str = "openLab";
/// How often, at most, the run loop waits between turns: device news is seen this late.
const PUMP_EVERY: Duration = Duration::from_millis(50);
/// A received SysEx that a packet does not finish is held for the next one up to this size; a
/// longer one is dropped.
const MAX_HELD_SYSEX: usize = 4096;
/// The most bytes one CoreMIDI packet carries.
const MAX_PACKET: usize = u16::MAX as usize;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, after_one_source: u8) -> i32;
}

fn failed(status: OSStatus) -> String {
    format!("CoreMIDI error {status}")
}

/// The devices, the client that sees them, and the endpoints listed under each name at the last
/// look.
pub(crate) struct MacMidi {
    client: Client,
    output: Arc<coremidi::OutputPort>,
    sources: BTreeMap<String, Vec<Source>>,
    destinations: BTreeMap<String, Vec<Destination>>,
    /// Names whose endpoints changed at the last look while the name stayed listed.
    replaced: Vec<String>,
}

impl MacMidi {
    /// Called on the MIDI thread, before any other CoreMIDI client is made in the process.
    pub(crate) fn new() -> Result<Self, String> {
        let client = Client::new(CLIENT).map_err(failed)?;
        let output = client.output_port("openLab output").map_err(failed)?;
        Ok(Self {
            client,
            output: Arc::new(output),
            sources: BTreeMap::new(),
            destinations: BTreeMap::new(),
            replaced: Vec::new(),
        })
    }
}

/// The names of `endpoints` in the system's order, and the endpoints under each. One with no name
/// is left out.
fn listed<T>(
    endpoints: impl Iterator<Item = T>,
    name: impl Fn(&T) -> Option<String>,
) -> (Vec<String>, BTreeMap<String, Vec<T>>) {
    let mut names = Vec::new();
    let mut by_name: BTreeMap<String, Vec<T>> = BTreeMap::new();
    for endpoint in endpoints {
        let Some(n) = name(&endpoint) else {
            continue;
        };
        names.push(n.clone());
        by_name.entry(n).or_default().push(endpoint);
    }
    (names, by_name)
}

/// Names listed in both whose endpoints differ: a device that left and came back between looks,
/// or a second one of the same name.
fn changed<T: PartialEq>(
    before: &BTreeMap<String, Vec<T>>,
    now: &BTreeMap<String, Vec<T>>,
) -> Vec<String> {
    now.iter()
        .filter(|(name, endpoints)| before.get(*name).is_some_and(|b| b != *endpoints))
        .map(|(name, _)| name.clone())
        .collect()
}

impl Backend for MacMidi {
    fn ports(&mut self) -> Result<(Vec<String>, Vec<String>), String> {
        let (inputs, sources) = listed(Sources.into_iter(), |s| s.display_name());
        let (outputs, destinations) = listed(Destinations.into_iter(), |d| d.display_name());
        self.replaced = changed(&self.sources, &sources);
        self.replaced
            .extend(changed(&self.destinations, &destinations));
        self.sources = sources;
        self.destinations = destinations;
        Ok((inputs, outputs))
    }

    fn replaced(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replaced)
    }

    /// A port per source of that name (two of the same interface), each with its own held SysEx;
    /// dropping them disconnects and frees them.
    fn open_input(&mut self, name: &str, sink: InputSink) -> Result<Box<dyn Send>, String> {
        let sources = self
            .sources
            .get(name)
            .ok_or_else(|| "it is no longer listed".to_owned())?;
        let mut ports: Vec<InputPort> = Vec::new();
        for source in sources {
            let sink = sink.clone();
            let mut held = HeldSysEx::default();
            let port = self
                .client
                .input_port("openLab input", move |packets: &PacketList| {
                    for packet in packets.iter() {
                        held.feed(packet.data(), |bytes| sink.receive(bytes));
                    }
                })
                .map_err(failed)?;
            port.connect_source(source).map_err(failed)?;
            ports.push(port);
        }
        Ok(Box::new(ports))
    }

    fn open_output(&mut self, name: &str) -> Result<Box<dyn OutputPort>, String> {
        let destination = self
            .destinations
            .get(name)
            .and_then(|d| d.first())
            .cloned()
            .ok_or_else(|| "it is not connected".to_owned())?;
        Ok(Box::new(MacOutput {
            port: Arc::clone(&self.output),
            destination,
        }))
    }

    fn poll_every(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }

    fn pump(&mut self) {
        // SAFETY: kCFRunLoopDefaultMode is a constant CFString CoreFoundation keeps for the
        // process's life; running the current thread's run loop for one pass with no wait has no
        // other precondition.
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, 0) };
    }

    fn pump_every(&self) -> Option<Duration> {
        Some(PUMP_EVERY)
    }
}

/// One output device, sent to through the client's output port.
struct MacOutput {
    port: Arc<coremidi::OutputPort>,
    destination: Destination,
}

impl OutputPort for MacOutput {
    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > MAX_PACKET {
            return Err(format!("the message is longer than {MAX_PACKET} bytes"));
        }
        self.port
            .send(&self.destination, &PacketBuffer::new(0, bytes))
            .map_err(failed)
    }
}

/// The start of a received SysEx a packet did not finish, held until a later one does.
#[derive(Default)]
struct HeldSysEx {
    holding: bool,
    /// Grown past [`MAX_HELD_SYSEX`]: the rest is passed over to its end and nothing handed on.
    overflow: bool,
    bytes: Vec<u8>,
}

impl HeldSysEx {
    /// One packet's bytes: hands on what is whole (`deliver`), and holds a SysEx the packet
    /// starts and does not end. A status byte other than its end (or real time) abandons a held
    /// SysEx, as MIDI says: what was held is handed on unfinished (the reader drops it, or
    /// reports MSC cut short), then the rest.
    fn feed(&mut self, packet: &[u8], mut deliver: impl FnMut(&[u8])) {
        let mut rest = packet;
        if self.holding {
            let status = rest.iter().position(|b| (0x80..0xF8).contains(b));
            let (body, after) = rest.split_at(status.unwrap_or(rest.len()));
            self.keep(body);
            match after.split_first() {
                None => return,
                Some((&0xF7, tail)) => {
                    self.keep(&[0xF7]);
                    if !self.overflow {
                        deliver(&self.bytes);
                    }
                    rest = tail;
                }
                Some(_) => {
                    if !self.overflow {
                        deliver(&self.bytes);
                    }
                    rest = after;
                }
            }
            self.holding = false;
            self.overflow = false;
            self.bytes.clear();
        }
        let open = rest
            .iter()
            .rposition(|b| *b == 0xF0)
            .filter(|&at| !rest.iter().skip(at).any(|b| *b == 0xF7));
        let (whole, start) = rest.split_at(open.unwrap_or(rest.len()));
        if !whole.is_empty() {
            deliver(whole);
        }
        if !start.is_empty() {
            self.holding = true;
            self.keep(start);
        }
    }

    fn keep(&mut self, bytes: &[u8]) {
        if self.overflow {
            return;
        }
        if self.bytes.len() + bytes.len() > MAX_HELD_SYSEX {
            self.overflow = true;
            self.bytes.clear();
        } else {
            self.bytes.extend_from_slice(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn fed(packets: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut held = HeldSysEx::default();
        let mut out = Vec::new();
        for p in packets {
            held.feed(p, |b| out.push(b.to_vec()));
        }
        out
    }

    #[test]
    fn a_sysex_split_over_packets_is_handed_on_whole_with_what_follows() {
        let out = fed(&[
            &[0x90, 1, 127, 0xF0, 0x7F, 0x01],
            &[0x02, 0xF8, 0x01],
            &[0x01, 0xF7, 0x80, 1, 0],
        ]);
        assert_eq!(
            out,
            vec![
                vec![0x90, 1, 127],
                vec![0xF0, 0x7F, 0x01, 0x02, 0xF8, 0x01, 0x01, 0xF7],
                vec![0x80, 1, 0],
            ]
        );
    }

    #[test]
    fn a_status_byte_abandons_a_held_sysex_and_an_endless_one_is_dropped() {
        assert_eq!(
            fed(&[&[0xF0, 0x7F, 0x05], &[0x02, 0x90, 1, 127]]),
            vec![vec![0xF0, 0x7F, 0x05, 0x02], vec![0x90, 1, 127]]
        );
        let long = vec![0x01; MAX_HELD_SYSEX];
        assert_eq!(
            fed(&[&[0xF0], &long, &[0x01, 0xF7, 0x90, 1, 127]]),
            vec![vec![0x90, 1, 127]]
        );
        // A whole SysEx in one packet is not held.
        assert_eq!(
            fed(&[&[0xF0, 0x7F, 0xF7], &[0x01]]),
            vec![vec![0xF0, 0x7F, 0xF7], vec![0x01]]
        );
    }

    #[test]
    fn a_name_whose_endpoints_changed_is_replaced_and_a_new_or_gone_one_is_not() {
        let map = |entries: &[(&str, &[u32])]| -> BTreeMap<String, Vec<u32>> {
            entries
                .iter()
                .map(|(n, e)| ((*n).to_owned(), e.to_vec()))
                .collect()
        };
        let before = map(&[("Keys", &[1]), ("Pads", &[2]), ("Gone", &[3])]);
        let now = map(&[("Keys", &[4]), ("Pads", &[2]), ("New", &[5])]);
        assert_eq!(changed(&before, &now), vec!["Keys".to_owned()]);
    }
}
