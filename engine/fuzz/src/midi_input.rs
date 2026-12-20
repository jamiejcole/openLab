// SPDX-License-Identifier: GPL-3.0-or-later

//! The MIDI input fuzz body: arbitrary bytes as one packet from a MIDI device (running status,
//! real-time bytes anywhere, SysEx cut short, MSC) and as a SysEx cue's text. Never a panic;
//! the event cap holds and counts what it left out; what is read re-encodes to something that
//! reads back the same; a SysEx is held to the packet; MIDI timecode read from the packet (quarter
//! and full frames) is a time in range. Shared with openlab-core's `fuzz_midi` test.

use openlab_core::{
    MAX_MSC_FIELD, MAX_SYSEX_BYTES, MidiEvent, MscMessage, MtcFrame, MtcReader,
    midi_device_problem, msc_field_problem, parse_midi, parse_sysex,
};

pub fn run(data: &[u8]) -> Result<(), String> {
    let mut all = Vec::new();
    let skipped = parse_midi(data, &mut all, usize::MAX);
    if skipped != 0 {
        return Err(format!("{skipped} events left out with no cap"));
    }
    // Every event takes at least one byte of the packet (running status), so more than that is a
    // loop gone wrong.
    if all.len() > data.len() {
        return Err(format!("{} events from {} bytes", all.len(), data.len()));
    }
    let mut mtc = MtcReader::default();
    for event in &all {
        check_event(event, data.len())?;
        let read = match event {
            MidiEvent::Quarter(d) => mtc.quarter(*d),
            MidiEvent::SysEx { bytes, .. } => mtc.full(bytes),
            _ => None,
        };
        if let Some(frame) = read {
            check_mtc(&frame)?;
        }
    }

    for max in [0usize, 1, 3] {
        let mut capped = Vec::new();
        let left_out = parse_midi(data, &mut capped, max);
        if capped.len() > max {
            return Err(format!("{} events past the cap of {max}", capped.len()));
        }
        if capped.len() + left_out != all.len() || all.get(..capped.len()) != Some(&capped[..]) {
            return Err(format!("a cap of {max} changed what was read"));
        }
    }

    // A packet read again after a copy that appends to a vector already holding events keeps them.
    let mut appended = all.clone();
    parse_midi(data, &mut appended, usize::MAX);
    if appended.len() != all.len() * 2 {
        return Err("reading did not append".into());
    }

    // The same bytes as a SysEx cue's text and as a name or field.
    let text = String::from_utf8_lossy(data);
    if let Ok(bytes) = parse_sysex(&text)
        && (bytes.len() > MAX_SYSEX_BYTES || bytes.iter().any(|b| *b >= 0x80))
    {
        return Err(format!(
            "SysEx text read as {} bytes {bytes:?}",
            bytes.len()
        ));
    }
    let _ = msc_field_problem(&text);
    let _ = midi_device_problem(&text);
    Ok(())
}

fn check_event(event: &MidiEvent, packet: usize) -> Result<(), String> {
    match event {
        MidiEvent::Voice(v) => {
            if !(1..=16).contains(&v.channel) || v.data1 > 127 || v.data2 > 127 {
                return Err(format!("{v:?} out of range"));
            }
            let mut again = Vec::new();
            parse_midi(&v.bytes(), &mut again, usize::MAX);
            if again != [MidiEvent::Voice(*v)] {
                return Err(format!("{v:?} did not survive a round trip: {again:?}"));
            }
            let _ = v.to_string();
        }
        MidiEvent::Msc(m) => {
            for field in [&m.number, &m.list, &m.path].into_iter().flatten() {
                if field.len() > MAX_MSC_FIELD || msc_field_problem(field).is_some() {
                    return Err(format!("{m:?} holds a field MSC cannot send"));
                }
            }
            if MscMessage::parse(&m.bytes()).as_ref() != Some(m) {
                return Err(format!("{m:?} did not survive a round trip"));
            }
            let _ = m.to_string();
        }
        MidiEvent::Quarter(d) => {
            if *d >= 0x80 {
                return Err(format!("a quarter frame holding {d:#04x}"));
            }
        }
        MidiEvent::SysEx { bytes, .. } => {
            if bytes.first() != Some(&0xF0) || bytes.len() > packet {
                return Err(format!("a SysEx of {} bytes from {packet}", bytes.len()));
            }
            if bytes.iter().any(|b| *b >= 0xF8) {
                return Err("a real-time byte kept inside a SysEx".into());
            }
        }
    }
    Ok(())
}

fn check_mtc(f: &MtcFrame) -> Result<(), String> {
    let in_range = f.hours < 24
        && f.minutes < 60
        && f.seconds < 60
        && matches!(f.nominal, 24 | 25 | 30)
        && u32::from(f.frames) < f.nominal
        && f.ahead <= 3;
    if in_range {
        Ok(())
    } else {
        Err(format!("MIDI timecode read as {f:?}"))
    }
}
