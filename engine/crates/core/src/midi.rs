// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI (TRG-02, CT-31; QLab 5 manual pp. 114, 129, 354-355, 373-375): the bytes of MIDI
//! messages, read from a device or written for one; a cue's MIDI trigger; the workspace's MIDI
//! controls (voice messages and MIDI Show Control); MIDI output patches; and what a MIDI cue
//! sends. Pure: the engine owns the devices and calls these on what they deliver.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::fade_curve::{CurveShape, ShapeEval};
use crate::model::MidiPatchId;
use crate::network_send::{send_curve, straight_curve};
use crate::osc_controls::OscControlAction;

/// The highest value of a MIDI data byte.
pub const MIDI_DATA_MAX: u8 = 127;
/// The highest pitch bend value (14 bits); [`PITCH_BEND_CENTRE`] is no bend.
pub const PITCH_BEND_MAX: u16 = 16383;
pub const PITCH_BEND_CENTRE: u16 = 8192;
/// Most bytes a SysEx cue's message may hold between its F0 and F7.
pub const MAX_SYSEX_BYTES: usize = 1024;
/// Most characters a SysEx cue's text may hold (stored as typed; longer is refused and cut on
/// load). Room for [`MAX_SYSEX_BYTES`] written with a space after each byte, and more: a text over
/// the byte limit is kept and shows its cue broken, as QLab shows a bad length.
pub const MAX_SYSEX_TEXT: usize = 8 * MAX_SYSEX_BYTES;
/// Most characters an MSC cue number, list or path may hold.
pub const MAX_MSC_FIELD: usize = 32;
/// The MSC device ID every device answers to ("all-call").
pub const MSC_ALL_CALL: u8 = 127;
/// The highest MSC device ID a workspace may listen as (127 is the all-call, which it answers
/// to anyway).
pub const MAX_MSC_LISTEN_ID: u8 = 126;
/// Messages a second a MIDI cue fading a value sends at most (a value that did not change since
/// the last one sent is not sent again).
pub const MIDI_FADE_RATE: u32 = 30;
/// Most MIDI output patches a workspace may hold.
pub const MAX_MIDI_PATCHES: usize = 256;
/// Longest MIDI device name a patch may name, bytes.
pub const MAX_MIDI_DEVICE_NAME: usize = 255;

/// The MSC command formats a workspace answers to: the general Lighting, Sound and Video
/// categories (manual p. 355) and the all-types format.
pub const MSC_ANSWERED_FORMATS: [u8; 4] = [0x01, 0x10, 0x30, 0x7F];

/// The general MSC command formats a MIDI cue may send (the inspector's list), with their
/// numbers from the MSC specification.
pub const MSC_GENERAL_FORMATS: [(u8, &str); 8] = [
    (0x01, "lighting"),
    (0x10, "sound"),
    (0x20, "machinery"),
    (0x30, "video"),
    (0x40, "projection"),
    (0x50, "process_control"),
    (0x60, "pyro"),
    (0x7F, "all_types"),
];

// ---------------------------------------------------------------------------------------------
// Voice messages

/// A MIDI voice command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiCommand {
    NoteOn,
    NoteOff,
    ProgramChange,
    ControlChange,
    /// Polyphonic key pressure (aftertouch): note, pressure.
    KeyPressure,
    /// Channel pressure: pressure only.
    ChannelPressure,
    /// Pitch bend change: a 14-bit value, sent low 7 bits first.
    PitchBend,
}

impl MidiCommand {
    /// The status byte's high nibble.
    pub fn status(self) -> u8 {
        match self {
            Self::NoteOff => 0x80,
            Self::NoteOn => 0x90,
            Self::KeyPressure => 0xA0,
            Self::ControlChange => 0xB0,
            Self::ProgramChange => 0xC0,
            Self::ChannelPressure => 0xD0,
            Self::PitchBend => 0xE0,
        }
    }

    /// The command of a voice status byte.
    pub fn of_status(status: u8) -> Option<Self> {
        Some(match status & 0xF0 {
            0x80 => Self::NoteOff,
            0x90 => Self::NoteOn,
            0xA0 => Self::KeyPressure,
            0xB0 => Self::ControlChange,
            0xC0 => Self::ProgramChange,
            0xD0 => Self::ChannelPressure,
            0xE0 => Self::PitchBend,
            _ => return None,
        })
    }

    /// How many data bytes follow the status byte.
    pub fn data_len(self) -> usize {
        match self {
            Self::ProgramChange | Self::ChannelPressure => 1,
            _ => 2,
        }
    }

    /// Whether a MIDI cue can fade it from one value to another (manual p. 373).
    pub fn fades(self) -> bool {
        matches!(
            self,
            Self::ControlChange | Self::KeyPressure | Self::ChannelPressure | Self::PitchBend
        )
    }

    /// Whether a cue's MIDI trigger may be this command (pitch bend may not).
    pub fn triggers(self) -> bool {
        self != Self::PitchBend
    }

    /// Whether a workspace MIDI control may be this command (manual p. 354).
    pub fn controls(self) -> bool {
        matches!(
            self,
            Self::NoteOn | Self::NoteOff | Self::ProgramChange | Self::ControlChange
        )
    }
}

/// One received voice message. A pitch bend's `data1` is its low 7 bits, `data2` its high.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceMessage {
    pub command: MidiCommand,
    /// 1 to 16.
    pub channel: u8,
    pub data1: u8,
    /// 0 for a command with one data byte.
    pub data2: u8,
}

impl VoiceMessage {
    /// Its bytes.
    pub fn bytes(&self) -> Vec<u8> {
        let status = self.command.status() | (self.channel.clamp(1, 16) - 1);
        let mut out = vec![status, self.data1 & 0x7F];
        if self.command.data_len() == 2 {
            out.push(self.data2 & 0x7F);
        }
        out
    }

    /// Whether it ends a note: a note off, or a note on with velocity 0 (as many devices send).
    pub fn ends_note(&self) -> bool {
        self.command == MidiCommand::NoteOff
            || (self.command == MidiCommand::NoteOn && self.data2 == 0)
    }
}

impl fmt::Display for VoiceMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.command {
            MidiCommand::NoteOn => "note on",
            MidiCommand::NoteOff => "note off",
            MidiCommand::ProgramChange => "program change",
            MidiCommand::ControlChange => "control change",
            MidiCommand::KeyPressure => "key pressure",
            MidiCommand::ChannelPressure => "channel pressure",
            MidiCommand::PitchBend => "pitch bend",
        };
        match self.command {
            MidiCommand::PitchBend => write!(
                f,
                "{name} {} channel {}",
                u16::from(self.data2) << 7 | u16::from(self.data1),
                self.channel
            ),
            _ if self.command.data_len() == 1 => {
                write!(f, "{name} {} channel {}", self.data1, self.channel)
            }
            _ => write!(
                f,
                "{name} {} {} channel {}",
                self.data1, self.data2, self.channel
            ),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// MIDI Show Control

/// The MSC commands openLab sends and answers (manual pp. 355, 374).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MscCommand {
    Go,
    Stop,
    Resume,
    Load,
    AllOff,
    Reset,
    StandbyPlus,
    StandbyMinus,
    SequencePlus,
    SequenceMinus,
}

impl MscCommand {
    /// Every command, in the order the inspector lists them.
    pub const ALL: [Self; 10] = [
        Self::Go,
        Self::Stop,
        Self::Resume,
        Self::Load,
        Self::AllOff,
        Self::Reset,
        Self::StandbyPlus,
        Self::StandbyMinus,
        Self::SequencePlus,
        Self::SequenceMinus,
    ];

    /// Its number in the MSC specification.
    pub fn code(self) -> u8 {
        match self {
            Self::Go => 0x01,
            Self::Stop => 0x02,
            Self::Resume => 0x03,
            Self::Load => 0x05,
            Self::AllOff => 0x08,
            Self::Reset => 0x0A,
            Self::StandbyPlus => 0x11,
            Self::StandbyMinus => 0x12,
            Self::SequencePlus => 0x13,
            Self::SequenceMinus => 0x14,
        }
    }

    pub fn of_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.code() == code)
    }

    /// Whether it carries a cue number (and list and path); the standby and sequence commands
    /// carry only a list, ALL_OFF nothing.
    fn carries_number(self) -> bool {
        matches!(
            self,
            Self::Go | Self::Stop | Self::Resume | Self::Load | Self::Reset
        )
    }

    fn carries_list(self) -> bool {
        !matches!(self, Self::AllOff)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Go => "GO",
            Self::Stop => "STOP",
            Self::Resume => "RESUME",
            Self::Load => "LOAD",
            Self::AllOff => "ALL_OFF",
            Self::Reset => "RESET",
            Self::StandbyPlus => "STANDBY_+",
            Self::StandbyMinus => "STANDBY_-",
            Self::SequencePlus => "SEQUENCE_+",
            Self::SequenceMinus => "SEQUENCE_-",
        }
    }
}

/// An MSC message: `F0 7F <device> 02 <format> <command> <number> 00 <list> 00 <path> F7`.
/// Empty fields are absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MscMessage {
    pub device_id: u8,
    pub format: u8,
    pub command: MscCommand,
    pub number: Option<String>,
    pub list: Option<String>,
    pub path: Option<String>,
}

impl MscMessage {
    /// Its bytes. Fields hold only printable ASCII ([`msc_field_problem`]); a field after an
    /// empty one is written after an empty field so it keeps its place.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = vec![
            0xF0,
            0x7F,
            self.device_id & 0x7F,
            0x02,
            self.format & 0x7F,
            self.command.code(),
        ];
        let fields: Vec<&str> = if self.command.carries_number() {
            vec![
                self.number.as_deref().unwrap_or(""),
                self.list.as_deref().unwrap_or(""),
                self.path.as_deref().unwrap_or(""),
            ]
        } else if self.command.carries_list() {
            vec![self.list.as_deref().unwrap_or("")]
        } else {
            Vec::new()
        };
        // Trailing empty fields are left out; an empty one before a set one is kept (its 00).
        let used = fields
            .iter()
            .rposition(|f| !f.is_empty())
            .map_or(0, |i| i + 1);
        for (i, field) in fields.iter().take(used).enumerate() {
            if i > 0 {
                out.push(0x00);
            }
            out.extend(field.bytes().filter(|b| (0x20..0x7F).contains(b)));
        }
        out.push(0xF7);
        out
    }

    /// Reads an MSC message from a whole SysEx (`F0 ... F7`); `None` if it is not one, or names
    /// a command openLab does not answer, or a field is not printable ASCII.
    pub fn parse(sysex: &[u8]) -> Option<Self> {
        let [0xF0, 0x7F, device_id, 0x02, format, code, rest @ ..] = sysex else {
            return None;
        };
        let (0xF7, body) = rest.split_last().map(|(l, b)| (*l, b))? else {
            return None;
        };
        let command = MscCommand::of_code(*code)?;
        let mut parts = body.split(|b| *b == 0x00);
        let mut field = || -> Option<Option<String>> {
            match parts.next() {
                None => Some(None),
                Some([]) => Some(None),
                Some(p)
                    if p.len() <= MAX_MSC_FIELD && p.iter().all(|b| (0x20..0x7F).contains(b)) =>
                {
                    Some(Some(String::from_utf8_lossy(p).into_owned()))
                }
                Some(_) => None,
            }
        };
        let (number, list, path) = if command.carries_number() {
            (field()?, field()?, field()?)
        } else if command.carries_list() {
            (None, field()?, None)
        } else {
            (None, None, None)
        };
        Some(Self {
            device_id: *device_id,
            format: *format,
            command,
            number,
            list,
            path,
        })
    }
}

impl fmt::Display for MscMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MSC {} device {}", self.command.name(), self.device_id)?;
        if let Some(n) = &self.number {
            write!(f, " cue {n:?}")?;
        }
        if let Some(l) = &self.list {
            write!(f, " list {l:?}")?;
        }
        if let Some(p) = &self.path {
            write!(f, " path {p:?}")?;
        }
        Ok(())
    }
}

/// Why an MSC cue number, list or path cannot be sent, or `None`.
pub fn msc_field_problem(field: &str) -> Option<&'static str> {
    if field.chars().count() > MAX_MSC_FIELD {
        return Some("an MSC cue number, list or path holds at most 32 characters");
    }
    if !field.bytes().all(|b| (0x20..0x7F).contains(&b)) {
        return Some(
            "an MSC cue number, list or path holds only plain ASCII letters, digits and signs",
        );
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Reading bytes

/// A message read from a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MidiEvent {
    Voice(VoiceMessage),
    Msc(MscMessage),
    /// A SysEx message that is not MSC openLab reads. `malformed_msc`: the device ID of one with
    /// MSC's framing (`F0 7F <id> 02`) that does not read as a message, a command MSC does not
    /// define included, or of one cut short after `F0 7F <id>`; `None` for any other SysEx, and
    /// for well-formed MSC with a command openLab does not answer (SET, for one). `bytes`: as
    /// received, `F0` first (real-time bytes left out), for the log.
    SysEx {
        malformed_msc: Option<u8>,
        bytes: Vec<u8>,
    },
    /// An MTC quarter-frame message (`F1`): its data byte.
    Quarter(u8),
}

/// Whether `code` is a command the MSC standard defines (1.0 and its two-phase commands), so a
/// message with it is well formed even when openLab does not answer it.
fn msc_command_defined(code: u8) -> bool {
    matches!(code, 0x01..=0x0B | 0x10..=0x1E | 0x20..=0x26)
}

/// See [`MidiEvent::SysEx`]: the device ID of a whole SysEx `raw` with MSC's framing that
/// [`MscMessage::parse`] refused, unless its command is one MSC defines and openLab does not
/// answer.
fn malformed_msc(raw: &[u8]) -> Option<u8> {
    let [0xF0, 0x7F, device_id, 0x02, rest @ ..] = raw else {
        return None;
    };
    match rest {
        [_format, code, ..]
            if MscCommand::of_code(*code).is_none() && msc_command_defined(*code) =>
        {
            None
        }
        _ => Some(*device_id),
    }
}

/// See [`MidiEvent::SysEx`]: the device ID of a SysEx `raw` cut short (no `F7`) that has MSC's
/// framing as far as it goes.
fn cut_off_msc(raw: &[u8]) -> Option<u8> {
    match raw {
        [0xF0, 0x7F, device_id] | [0xF0, 0x7F, device_id, 0x02, ..] => Some(*device_id),
        _ => None,
    }
}

/// Reads the messages in `bytes` (one packet from a device: whole messages, running status
/// allowed) into `out`, at most `max` of them; returns how many were left out. Real-time bytes
/// are skipped wherever they are; an MTC quarter frame is read, other system common messages
/// and stray data bytes are dropped. A
/// SysEx ends at `F7`; another status byte or the packet's end cuts it short, and it is dropped
/// (one with MSC's framing so far is read as malformed MSC). Never panics, whatever the bytes.
pub fn parse_midi(bytes: &[u8], out: &mut Vec<MidiEvent>, max: usize) -> usize {
    let mut skipped = 0usize;
    let mut push = |out: &mut Vec<MidiEvent>, event| {
        if out.len() < max {
            out.push(event);
        } else {
            skipped = skipped.saturating_add(1);
        }
    };
    let mut running: Option<u8> = None;
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b >= 0xF8 {
            // Real time (clock, start, stop, active sensing): no data, may sit anywhere.
            i += 1;
            continue;
        }
        if b == 0xF0 {
            running = None;
            // A SysEx runs to F7; real-time bytes inside it are dropped from its body. Any other
            // status byte ends it unfinished, as MIDI says, and is read next.
            let rest = bytes.get(i..).unwrap_or_default();
            let stop = rest
                .iter()
                .skip(1)
                .position(|x| (0x80..0xF8).contains(x))
                .map(|p| p + 1);
            let finished = stop.is_some_and(|e| rest.get(e) == Some(&0xF7));
            let len = match stop {
                Some(e) if finished => e + 1,
                Some(e) => e,
                None => rest.len(),
            };
            let raw: Vec<u8> = rest
                .iter()
                .take(len)
                .copied()
                .filter(|x| *x < 0xF8)
                .collect();
            if finished {
                let event = match MscMessage::parse(&raw) {
                    Some(m) => MidiEvent::Msc(m),
                    None => MidiEvent::SysEx {
                        malformed_msc: malformed_msc(&raw),
                        bytes: raw,
                    },
                };
                push(out, event);
            } else if let Some(id) = cut_off_msc(&raw) {
                push(
                    out,
                    MidiEvent::SysEx {
                        malformed_msc: Some(id),
                        bytes: raw,
                    },
                );
            }
            i += len;
            continue;
        }
        if b == 0xF1 {
            // An MTC quarter frame: one data byte (real-time bytes may come between). Cancels
            // running status; cut short by a status byte or the packet's end, it is dropped.
            running = None;
            let mut j = i + 1;
            while bytes.get(j).is_some_and(|&d| d >= 0xF8) {
                j += 1;
            }
            match bytes.get(j) {
                Some(&d) if d < 0x80 => {
                    push(out, MidiEvent::Quarter(d));
                    i = j + 1;
                }
                _ => i = j,
            }
            continue;
        }
        if b >= 0xF2 {
            // Other system common: cancels running status; its data bytes are skipped as strays.
            running = None;
            i += 1;
            continue;
        }
        let (status, start) = if b >= 0x80 {
            running = Some(b);
            (b, i + 1)
        } else if let Some(s) = running {
            (s, i)
        } else {
            i += 1;
            continue;
        };
        let Some(command) = MidiCommand::of_status(status) else {
            i += 1;
            continue;
        };
        let len = command.data_len();
        let mut data = [0u8; 2];
        let mut j = start;
        let mut got = 0usize;
        while got < len {
            match bytes.get(j) {
                Some(&d) if d >= 0xF8 => j += 1,
                Some(&d) if d < 0x80 => {
                    if let Some(slot) = data.get_mut(got) {
                        *slot = d;
                    }
                    got += 1;
                    j += 1;
                }
                _ => break,
            }
        }
        if got < len {
            // Cut short by the packet's end or a new status: dropped.
            i = j.max(i + 1);
            continue;
        }
        let [data1, data2] = data;
        push(
            out,
            MidiEvent::Voice(VoiceMessage {
                command,
                channel: (status & 0x0F) + 1,
                data1,
                data2: if len == 2 { data2 } else { 0 },
            }),
        );
        i = j;
    }
    skipped
}

// ---------------------------------------------------------------------------------------------
// Matching: cue triggers and workspace controls

/// A data byte as a trigger or control matches it: `any`, a value, or above or below one
/// (written `any`, `64`, `>0`, `<100`; manual p. 354).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ByteMatch {
    Any,
    Is(u8),
    Above(u8),
    Below(u8),
}

impl ByteMatch {
    pub fn matches(self, value: u8) -> bool {
        match self {
            Self::Any => true,
            Self::Is(v) => value == v,
            Self::Above(v) => value > v,
            Self::Below(v) => value < v,
        }
    }

    /// The value it names, if any.
    pub fn value(self) -> Option<u8> {
        match self {
            Self::Any => None,
            Self::Is(v) | Self::Above(v) | Self::Below(v) => Some(v),
        }
    }

    /// The same match with its value put within a data byte's range.
    pub fn clamped(self) -> Self {
        match self {
            Self::Any => Self::Any,
            Self::Is(v) => Self::Is(v.min(MIDI_DATA_MAX)),
            Self::Above(v) => Self::Above(v.min(MIDI_DATA_MAX)),
            Self::Below(v) => Self::Below(v.min(MIDI_DATA_MAX)),
        }
    }
}

impl fmt::Display for ByteMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("any"),
            Self::Is(v) => write!(f, "{v}"),
            Self::Above(v) => write!(f, ">{v}"),
            Self::Below(v) => write!(f, "<{v}"),
        }
    }
}

impl FromStr for ByteMatch {
    type Err = &'static str;

    /// `any` (any case), `n`, `>n` or `<n` with n a whole number (validation puts a value above
    /// 127 at 127), spaces around it ignored.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const WHY: &str = "a byte is any, a number from 0 to 127, or > or < and a number";
        let text = text.trim();
        if text.eq_ignore_ascii_case("any") {
            return Ok(Self::Any);
        }
        let (make, digits): (fn(u8) -> Self, &str) = if let Some(rest) = text.strip_prefix('>') {
            (Self::Above, rest)
        } else if let Some(rest) = text.strip_prefix('<') {
            (Self::Below, rest)
        } else {
            (Self::Is, text)
        };
        let digits = digits.trim();
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(WHY);
        }
        // Above 255 reads as 255, so a stored value out of range loads (and is put at 127).
        let value = if digits.len() > 3 {
            u8::MAX
        } else {
            digits
                .parse::<u16>()
                .map_or(u8::MAX, |v| u8::try_from(v).unwrap_or(u8::MAX))
        };
        Ok(make(value))
    }
}

impl Serialize for ByteMatch {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ByteMatch {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The channel a cue's MIDI trigger listens on: the workspace's (its MIDI controls' channel),
/// any, or one of 1 to 16 (manual pp. 102, 129). In a file `"workspace"`, `"any"` or a number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TriggerChannel {
    #[default]
    Workspace,
    Any,
    /// 1 to 16 (validation puts any other at the workspace's).
    Channel(u8),
}

impl TriggerChannel {
    /// Whether a message on `channel` (1 to 16) is heard, the workspace listening on
    /// `workspace` (`None`: any).
    pub fn hears(self, channel: u8, workspace: Option<u8>) -> bool {
        match self {
            Self::Any => true,
            Self::Channel(c) => c == channel,
            Self::Workspace => workspace.is_none_or(|w| w == channel),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum ChannelRepr {
    Number(u64),
    Word(String),
}

impl Serialize for TriggerChannel {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Workspace => ChannelRepr::Word("workspace".to_owned()),
            Self::Any => ChannelRepr::Word("any".to_owned()),
            Self::Channel(c) => ChannelRepr::Number(u64::from(*c)),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for TriggerChannel {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match ChannelRepr::deserialize(d)? {
            // Out of range reads as 0, which validation puts at the workspace's channel.
            ChannelRepr::Number(c) => Ok(Self::Channel(u8::try_from(c).unwrap_or(0))),
            ChannelRepr::Word(w) if w == "workspace" => Ok(Self::Workspace),
            ChannelRepr::Word(w) if w == "any" => Ok(Self::Any),
            ChannelRepr::Word(_) => Err(serde::de::Error::custom(
                "a MIDI trigger channel is \"workspace\", \"any\" or 1 to 16",
            )),
        }
    }
}

/// A cue's MIDI trigger (manual p. 129): a voice message that starts the cue, wherever the
/// playhead is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiTrigger {
    pub enabled: bool,
    /// Any voice command but pitch bend.
    pub command: MidiCommand,
    pub channel: TriggerChannel,
    /// Note, controller or program number; a channel pressure's pressure.
    pub byte1: ByteMatch,
    /// Velocity, value or pressure; ignored for a command with one data byte.
    pub byte2: ByteMatch,
}

impl Default for MidiTrigger {
    /// Off, note on 60 at any velocity above 0, on the workspace channel.
    fn default() -> Self {
        Self {
            enabled: false,
            command: MidiCommand::NoteOn,
            channel: TriggerChannel::Workspace,
            byte1: ByteMatch::Is(60),
            byte2: ByteMatch::Above(0),
        }
    }
}

impl MidiTrigger {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Whether `message` starts the cue, the workspace listening on `workspace`.
    pub fn fires(&self, message: &VoiceMessage, workspace: Option<u8>) -> bool {
        self.enabled
            && message.command == self.command
            && self.channel.hears(message.channel, workspace)
            && self.byte1.matches(message.data1)
            && (self.command.data_len() == 1 || self.byte2.matches(message.data2))
    }

    /// Whether `message` is the release of a note-on trigger's key: a note off (any velocity)
    /// or a note on at velocity 0 of a note it fires for, on a channel it hears, that does not
    /// itself fire it.
    pub fn released_by(&self, message: &VoiceMessage, workspace: Option<u8>) -> bool {
        self.enabled
            && self.command == MidiCommand::NoteOn
            && message.ends_note()
            && self.channel.hears(message.channel, workspace)
            && self.byte1.matches(message.data1)
            && !self.fires(message, workspace)
    }
}

/// One workspace MIDI control: the voice message that runs an action (manual p. 354).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiControl {
    pub action: OscControlAction,
    /// Note on, note off, program change or control change.
    pub command: MidiCommand,
    pub byte1: ByteMatch,
    /// Ignored for a program change.
    pub byte2: ByteMatch,
}

impl MidiControl {
    fn fires(&self, message: &VoiceMessage) -> bool {
        message.command == self.command
            && self.byte1.matches(message.data1)
            && (self.command.data_len() == 1 || self.byte2.matches(message.data2))
    }
}

/// The workspace's MIDI controls (QLab 5 Workspace Settings, Controls, MIDI; manual pp. 354-355).
/// Absent in a file: off, channel any, no controls, MSC off at device ID 0.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiControls {
    /// The channel the workspace listens on, 1 to 16; `None`: any. Also the channel of every cue
    /// trigger set to the workspace's.
    pub channel: Option<u8>,
    /// "Musical" (voice message) controls are on.
    pub musical: bool,
    /// Each action at most once; an action not listed has no message.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<MidiControl>,
    /// MIDI Show Control messages are answered.
    pub msc: bool,
    /// The MSC device ID it answers as, 0 to [`MAX_MSC_LISTEN_ID`] (and always 127).
    pub msc_device_id: u8,
}

impl MidiControls {
    /// As a new workspace has them (left out of a file).
    pub fn is_off(&self) -> bool {
        *self == Self::default()
    }

    /// The message set for `action`.
    pub fn get(&self, action: OscControlAction) -> Option<&MidiControl> {
        self.controls.iter().find(|c| c.action == action)
    }

    /// The actions `message` runs, in the settings page's order: none while musical controls
    /// are off or on another channel.
    pub fn actions_for(&self, message: &VoiceMessage) -> Vec<OscControlAction> {
        if !self.musical || self.channel.is_some_and(|c| c != message.channel) {
            return Vec::new();
        }
        OscControlAction::ALL
            .into_iter()
            .filter(|a| self.get(*a).is_some_and(|c| c.fires(message)))
            .collect()
    }

    /// Whether the key `release` lets go of is a workspace control's when it is pressed.
    pub fn takes_key_of(&self, release: &VoiceMessage) -> bool {
        !self
            .actions_for(&VoiceMessage {
                command: MidiCommand::NoteOn,
                data2: 127,
                ..*release
            })
            .is_empty()
    }

    /// Whether an MSC message is for this workspace: MSC on, its device ID or the all-call,
    /// and a format it answers.
    pub fn hears_msc(&self, message: &MscMessage) -> bool {
        self.answers_msc_device(message.device_id) && MSC_ANSWERED_FORMATS.contains(&message.format)
    }

    /// Whether MSC is on and `device_id` is the workspace's or the all-call.
    pub fn answers_msc_device(&self, device_id: u8) -> bool {
        self.msc && (device_id == self.msc_device_id || device_id == MSC_ALL_CALL)
    }
}

// ---------------------------------------------------------------------------------------------
// Overrides

/// The MIDI overrides (QLab 5 Override Controls, manual p. 162): each kind of MIDI input and
/// output can be switched off on its own, for every open workspace; engine memory only, never
/// saved. `true`: that kind is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiOverrides {
    /// "Musical" voice messages received: cue triggers and workspace MIDI controls.
    pub voice_input_disabled: bool,
    /// MSC received.
    pub msc_input_disabled: bool,
    /// SysEx received (other than MSC): openLab does not act on it, so only the log notes it.
    pub sysex_input_disabled: bool,
    /// Voice messages MIDI cues send.
    pub voice_output_disabled: bool,
    /// MSC MIDI cues send.
    pub msc_output_disabled: bool,
    /// SysEx MIDI cues send.
    pub sysex_output_disabled: bool,
}

impl MidiOverrides {
    /// None of them on.
    pub fn is_off(&self) -> bool {
        *self == Self::default()
    }

    /// Whether a MIDI cue's `kind` of message is not sent.
    pub fn output_disabled(&self, kind: MidiMessageType) -> bool {
        match kind {
            MidiMessageType::Voice => self.voice_output_disabled,
            MidiMessageType::Msc => self.msc_output_disabled,
            MidiMessageType::Sysex => self.sysex_output_disabled,
        }
    }

    /// Whether any input kind is off (the workspace footer's red message).
    pub fn any_input_disabled(&self) -> bool {
        self.voice_input_disabled || self.msc_input_disabled || self.sysex_input_disabled
    }
}

// ---------------------------------------------------------------------------------------------
// Output patches

/// A MIDI output patch (manual p. 114): a named destination for MIDI cues, sending to the MIDI
/// device of that name on this machine. A device absent here leaves the name as it is and the
/// patch's cues broken until it appears.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiPatch {
    pub id: MidiPatchId,
    pub name: String,
    /// The device's name as the system lists it; `None`: not chosen (the patch reads unset).
    #[serde(default)]
    pub device: Option<String>,
}

/// Why a MIDI device name cannot be stored, or `None`.
pub fn midi_device_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("a MIDI device name is not empty")
    } else if name.len() > MAX_MIDI_DEVICE_NAME {
        Some("a MIDI device name is at most 255 bytes")
    } else if name.chars().any(char::is_control) {
        Some("a MIDI device name has no control characters")
    } else {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// The MIDI cue

/// What a MIDI cue sends (manual p. 373).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiMessageType {
    #[default]
    Voice,
    Msc,
    Sysex,
}

/// Why a SysEx cue's text cannot be sent (manual p. 375's "Invalid SysEx message length" and
/// "Invalid characters").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SysExProblem {
    Empty,
    /// A character that is neither a hex digit nor a space.
    InvalidCharacters,
    /// An odd count of hex digits: the last byte is half written.
    OddDigits,
    /// A byte of 80 or above (a status byte, F0 and F7 included) inside the message.
    StatusByte,
    /// More than [`MAX_SYSEX_BYTES`].
    TooLong,
}

impl fmt::Display for SysExProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "the SysEx message is empty",
            Self::InvalidCharacters => {
                "the SysEx message holds characters other than hex digits and spaces"
            }
            Self::OddDigits => "the SysEx message has an odd count of hex digits",
            Self::StatusByte => {
                "the SysEx message holds a byte of 80 or above (leave out F0 and F7)"
            }
            Self::TooLong => "the SysEx message is longer than 1024 bytes",
        })
    }
}

/// Why a text of hex digit pairs names no bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HexIssue {
    Empty,
    /// Neither a hex digit nor white space.
    Character,
    /// A byte with one digit, or split by white space.
    Odd,
}

/// The bytes a text of hex digits names: two to a byte, white space between bytes or not at all.
pub(crate) fn hex_pairs(text: &str) -> Result<Vec<u8>, HexIssue> {
    if text
        .chars()
        .any(|c| !c.is_ascii_hexdigit() && !c.is_whitespace())
    {
        return Err(HexIssue::Character);
    }
    let digits: Vec<u8> = text
        .bytes()
        .filter(u8::is_ascii_hexdigit)
        .map(|b| match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            _ => b - b'A' + 10,
        })
        .collect();
    if digits.is_empty() {
        return Err(HexIssue::Empty);
    }
    // A byte's two digits may not be split by a space: "4 3" is two bytes, so it is odd.
    let words_odd = text.split_whitespace().any(|w| !w.len().is_multiple_of(2));
    if !digits.len().is_multiple_of(2) || words_odd {
        return Err(HexIssue::Odd);
    }
    Ok(digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[hi, lo]| hi << 4 | lo)
        .collect())
}

/// The bytes a SysEx cue's text names, between F0 and F7 (manual p. 374).
pub fn parse_sysex(text: &str) -> Result<Vec<u8>, SysExProblem> {
    let bytes = hex_pairs(text).map_err(|e| match e {
        HexIssue::Character => SysExProblem::InvalidCharacters,
        HexIssue::Empty => SysExProblem::Empty,
        HexIssue::Odd => SysExProblem::OddDigits,
    })?;
    if bytes.iter().any(|b| *b >= 0x80) {
        return Err(SysExProblem::StatusByte);
    }
    if bytes.len() > MAX_SYSEX_BYTES {
        return Err(SysExProblem::TooLong);
    }
    Ok(bytes)
}

/// A MIDI cue's message, stored as fields of its kind: every message type's settings are kept,
/// so switching the type back finds them again (as QLab's inspector does). A field missing from a
/// file is its default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiCue {
    pub message_type: MidiMessageType,
    /// The voice command.
    pub command: MidiCommand,
    /// 1 to 16.
    pub channel: u8,
    /// Note, controller or program number; a channel pressure's pressure. 0 to 127.
    pub byte1: u8,
    /// Velocity, value or pressure. 0 to 127.
    pub byte2: u8,
    /// A pitch bend's value, 0 to [`PITCH_BEND_MAX`].
    pub bend: u16,
    /// "Fade over duration": a fadeable command moves its value to `fade_to` over `duration`.
    pub fade: bool,
    /// Seconds, 0 to `MAX_TIME`.
    pub duration: f64,
    /// Where the fade ends: a data byte (0 to 127), or a pitch bend value.
    pub fade_to: u16,
    pub fade_curve: CurveShape,
    /// The MSC command format, 1 to 127 ([`MSC_GENERAL_FORMATS`] lists the general ones).
    pub msc_format: u8,
    pub msc_command: MscCommand,
    /// 0 to 127 (127: every device).
    pub msc_device_id: u8,
    pub q_number: String,
    pub q_list: String,
    pub q_path: String,
    /// The SysEx message as typed, without F0 and F7.
    pub sysex: String,
}

impl Default for MidiCue {
    /// A note on, channel 1, note 60, velocity 64; MSC GO to device 0 in the lighting format;
    /// no SysEx.
    fn default() -> Self {
        Self {
            message_type: MidiMessageType::Voice,
            command: MidiCommand::NoteOn,
            channel: 1,
            byte1: 60,
            byte2: 64,
            bend: PITCH_BEND_CENTRE,
            fade: false,
            duration: 0.0,
            fade_to: 0,
            fade_curve: straight_curve(),
            msc_format: 0x01,
            msc_command: MscCommand::Go,
            msc_device_id: 0,
            q_number: String::new(),
            q_list: String::new(),
            q_path: String::new(),
            sysex: String::new(),
        }
    }
}

/// Why a MIDI cue's message cannot be sent: what makes the cue broken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiCueProblem {
    SysEx(SysExProblem),
}

impl MidiCue {
    /// Whether it sends more than once: a fadeable voice command fading over a duration.
    pub fn is_timed(&self) -> bool {
        self.message_type == MidiMessageType::Voice
            && self.command.fades()
            && self.fade
            && self.duration > 0.0
    }

    /// The largest value its faded value takes.
    fn value_max(&self) -> u16 {
        if self.command == MidiCommand::PitchBend {
            PITCH_BEND_MAX
        } else {
            u16::from(MIDI_DATA_MAX)
        }
    }

    /// The value a fade starts from.
    pub fn start_value(&self) -> u16 {
        match self.command {
            MidiCommand::PitchBend => self.bend,
            MidiCommand::ChannelPressure => u16::from(self.byte1),
            _ => u16::from(self.byte2),
        }
        .min(self.value_max())
    }

    /// The fade's value at `share` (0 start, 1 end) along its curve, rounded, never outside its
    /// range.
    pub fn value_at(&self, curve: &ShapeEval, share: f64) -> u16 {
        let from = f64::from(self.start_value());
        let to = f64::from(self.fade_to.min(self.value_max()));
        let p = curve.progress(true, share.clamp(0.0, 1.0));
        let v = (from + (to - from) * p).round();
        if v.is_nan() {
            return self.start_value();
        }
        // In range: both ends are, and a valid curve's progress is 0 to 1; clamped anyway.
        v.clamp(0.0, f64::from(self.value_max())) as u16
    }

    /// The voice message with its faded value `value` put in.
    pub fn voice_with(&self, value: u16) -> VoiceMessage {
        let byte = |v: u16| u8::try_from(v.min(u16::from(MIDI_DATA_MAX))).unwrap_or(MIDI_DATA_MAX);
        let mut m = VoiceMessage {
            command: self.command,
            channel: self.channel.clamp(1, 16),
            data1: byte(u16::from(self.byte1)),
            data2: byte(u16::from(self.byte2)),
        };
        match self.command {
            MidiCommand::PitchBend => {
                let v = value.min(PITCH_BEND_MAX);
                m.data1 = byte(v & 0x7F);
                m.data2 = byte(v >> 7);
            }
            MidiCommand::ChannelPressure => m.data1 = byte(value),
            MidiCommand::ControlChange | MidiCommand::KeyPressure => m.data2 = byte(value),
            _ => {}
        }
        if self.command.data_len() == 1 {
            m.data2 = 0;
        }
        m
    }

    /// The MSC message it sends.
    pub fn msc(&self) -> MscMessage {
        let field = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        MscMessage {
            device_id: self.msc_device_id.min(MSC_ALL_CALL),
            format: self.msc_format,
            command: self.msc_command,
            number: field(&self.q_number),
            list: field(&self.q_list),
            path: field(&self.q_path),
        }
    }

    /// The bytes of the one message it sends without a duration, also what Send sends: a fade's
    /// start when it fades over a duration, its end when it fades over none.
    pub fn single_message(&self) -> Result<Vec<u8>, MidiCueProblem> {
        match self.message_type {
            MidiMessageType::Voice => {
                let value = if self.command.fades() && self.fade && !self.is_timed() {
                    self.fade_to
                } else {
                    self.start_value()
                };
                Ok(self.voice_with(value).bytes())
            }
            MidiMessageType::Msc => Ok(self.msc().bytes()),
            MidiMessageType::Sysex => {
                let body = parse_sysex(&self.sysex).map_err(MidiCueProblem::SysEx)?;
                let mut out = Vec::with_capacity(body.len() + 2);
                out.push(0xF0);
                out.extend(body);
                out.push(0xF7);
                Ok(out)
            }
        }
    }

    /// The curve its fade follows (a straight line when the stored one is not valid).
    pub fn curve(&self) -> ShapeEval {
        send_curve(&self.fade_curve)
    }

    /// Puts every field it may not hold in range; returns each field put right, for a warning.
    /// The SysEx text is cut to [`MAX_SYSEX_TEXT`] only: what it says is judged when the cue
    /// runs (a bad one shows the cue broken), as QLab keeps it.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let mut fixed = Vec::new();
        if !(1..=16).contains(&self.channel) {
            self.channel = self.channel.clamp(1, 16);
            fixed.push("channel");
        }
        for (name, b) in [("byte1", &mut self.byte1), ("byte2", &mut self.byte2)] {
            if *b > MIDI_DATA_MAX {
                *b = MIDI_DATA_MAX;
                fixed.push(name);
            }
        }
        if self.bend > PITCH_BEND_MAX {
            self.bend = PITCH_BEND_MAX;
            fixed.push("bend");
        }
        if self.fade_to > self.value_max() {
            self.fade_to = self.value_max();
            fixed.push("fade_to");
        }
        if !(0.0..=crate::cue::MAX_TIME).contains(&self.duration) {
            self.duration = if self.duration.is_finite() {
                self.duration.clamp(0.0, crate::cue::MAX_TIME)
            } else {
                0.0
            };
            fixed.push("duration");
        }
        if !self.fade_curve.is_valid() {
            self.fade_curve = straight_curve();
            fixed.push("fade_curve");
        }
        if !(1..=0x7F).contains(&self.msc_format) {
            self.msc_format = 0x01;
            fixed.push("msc_format");
        }
        if self.msc_device_id > MSC_ALL_CALL {
            self.msc_device_id = MSC_ALL_CALL;
            fixed.push("msc_device_id");
        }
        for (name, field) in [
            ("q_number", &mut self.q_number),
            ("q_list", &mut self.q_list),
            ("q_path", &mut self.q_path),
        ] {
            if msc_field_problem(field).is_some() {
                *field = field
                    .chars()
                    .filter(|c| (' '..='~').contains(c))
                    .take(MAX_MSC_FIELD)
                    .collect();
                fixed.push(name);
            }
        }
        if self.sysex.chars().count() > MAX_SYSEX_TEXT {
            self.sysex = self.sysex.chars().take(MAX_SYSEX_TEXT).collect();
            fixed.push("sysex");
        }
        fixed
    }

    /// Why its SysEx cannot be sent, while it is a SysEx cue.
    pub fn problem(&self) -> Option<MidiCueProblem> {
        match self.message_type {
            MidiMessageType::Sysex => parse_sysex(&self.sysex).err().map(MidiCueProblem::SysEx),
            MidiMessageType::Voice | MidiMessageType::Msc => None,
        }
    }
}

/// Puts a trigger's values in range; returns each field put right.
pub(crate) fn repair_trigger(trigger: &mut MidiTrigger) -> Vec<&'static str> {
    let mut fixed = Vec::new();
    if !trigger.command.triggers() {
        trigger.command = MidiCommand::NoteOn;
        fixed.push("command");
    }
    if let TriggerChannel::Channel(c) = trigger.channel
        && !(1..=16).contains(&c)
    {
        trigger.channel = TriggerChannel::Workspace;
        fixed.push("channel");
    }
    for (name, b) in [("byte1", &mut trigger.byte1), ("byte2", &mut trigger.byte2)] {
        if *b != b.clamped() {
            *b = b.clamped();
            fixed.push(name);
        }
    }
    fixed
}

/// Puts the workspace's MIDI controls in range; returns each field put right.
pub(crate) fn repair_controls(controls: &mut MidiControls) -> Vec<&'static str> {
    let mut fixed = Vec::new();
    if controls.channel.is_some_and(|c| !(1..=16).contains(&c)) {
        controls.channel = None;
        fixed.push("channel");
    }
    if controls.msc_device_id > MAX_MSC_LISTEN_ID {
        controls.msc_device_id = MAX_MSC_LISTEN_ID;
        fixed.push("msc_device_id");
    }
    let before = controls.controls.len();
    let mut seen = Vec::new();
    controls.controls.retain(|c| {
        let keep = c.command.controls() && !seen.contains(&c.action);
        seen.push(c.action);
        keep
    });
    if controls.controls.len() != before {
        fixed.push("controls");
    }
    for c in &mut controls.controls {
        if c.byte1 != c.byte1.clamped() || c.byte2 != c.byte2.clamped() {
            c.byte1 = c.byte1.clamped();
            c.byte2 = c.byte2.clamped();
            fixed.push("controls");
        }
    }
    fixed
}
