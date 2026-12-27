// SPDX-License-Identifier: GPL-3.0-or-later

//! What a Network cue sends on a patch that is not OSC (CT-30; QLab 5 manual pp. 369-371): the
//! bytes of the text typed in it, or the bytes its hex digits name. They go out once, as they
//! are: a text or hex cue has no duration and no fade, whatever it has stored for an OSC patch.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::cue::OscArg;
use crate::model::{NetworkPatchId, Workspace};

/// Most bytes one text or hex message sends, as an OSC message: one datagram on every platform.
pub const MAX_RAW_MESSAGE_BYTES: usize = 8192;
/// Most bytes of text a Network cue stores, as an OSC address: commands refuse more, load cuts it.
pub const MAX_NETWORK_TEXT_BYTES: usize = 64 * 1024;

/// What the cues on a network patch send.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMessageType {
    /// An OSC message, once or over a duration.
    #[default]
    Osc,
    /// The text typed, as ASCII bytes.
    Text,
    /// The bytes named by hex digit pairs.
    Hex,
}

impl NetworkMessageType {
    /// Every type, in the order the apps offer them.
    pub const ALL: [Self; 3] = [Self::Osc, Self::Text, Self::Hex];

    pub fn is_osc(&self) -> bool {
        *self == Self::Osc
    }
}

/// Why a text or hex cue's message cannot be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkTextProblem {
    /// Nothing typed (for hex: nothing but blanks).
    Empty,
    /// A text with a character that is not ASCII.
    NotAscii,
    /// A character that is neither a hex digit nor a blank.
    NotHex,
    /// A hex byte with one digit, or split by a blank.
    OddDigits,
    /// More than [`MAX_RAW_MESSAGE_BYTES`] to send.
    TooLong,
}

impl fmt::Display for NetworkTextProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "the message is empty",
            Self::NotAscii => "the text holds a character that is not ASCII",
            Self::NotHex => "the message holds characters other than hex digits and blanks",
            Self::OddDigits => "the message has an odd count of hex digits",
            Self::TooLong => "the message is longer than 8192 bytes",
        })
    }
}

/// A message as it goes to a destination, in the form its cue's run started with.
#[derive(Clone, Debug, PartialEq)]
pub enum NetworkMessage {
    Osc {
        address: String,
        args: Vec<OscArg>,
    },
    /// Exactly these bytes, unframed; `hex`: typed as hex digits, so a log shows them so.
    Bytes {
        bytes: Vec<u8>,
        hex: bool,
    },
}

/// The bytes `text` stands for as plain text: as typed, each line break one LF, nothing added.
pub fn text_bytes(text: &str) -> Result<Vec<u8>, NetworkTextProblem> {
    if text.is_empty() {
        return Err(NetworkTextProblem::Empty);
    }
    if !text.is_ascii() {
        return Err(NetworkTextProblem::NotAscii);
    }
    let bytes = text.replace("\r\n", "\n").replace('\r', "\n").into_bytes();
    if bytes.len() > MAX_RAW_MESSAGE_BYTES {
        return Err(NetworkTextProblem::TooLong);
    }
    Ok(bytes)
}

/// The bytes `text` names as hex: two digits a byte, blanks and line breaks between bytes or
/// not at all.
pub fn hex_bytes(text: &str) -> Result<Vec<u8>, NetworkTextProblem> {
    let digits = crate::midi::hex_pairs(text).map_err(|e| match e {
        crate::midi::HexIssue::Character => NetworkTextProblem::NotHex,
        crate::midi::HexIssue::Empty => NetworkTextProblem::Empty,
        crate::midi::HexIssue::Odd => NetworkTextProblem::OddDigits,
    })?;
    if digits.len() > MAX_RAW_MESSAGE_BYTES {
        return Err(NetworkTextProblem::TooLong);
    }
    Ok(digits)
}

impl Workspace {
    /// What cues on network patch `id` send; OSC for a patch the workspace lacks.
    pub fn network_message_type(&self, id: NetworkPatchId) -> NetworkMessageType {
        (self.network_patches.iter())
            .find(|p| p.id == id)
            .map_or(NetworkMessageType::Osc, |p| p.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_goes_out_as_typed_with_each_line_break_one_lf() {
        assert_eq!(text_bytes("PLAY 1"), Ok(b"PLAY 1".to_vec()));
        assert_eq!(text_bytes("a\r\nb\rc\n"), Ok(b"a\nb\nc\n".to_vec()));
        assert_eq!(text_bytes(" "), Ok(b" ".to_vec()));
        assert_eq!(text_bytes(""), Err(NetworkTextProblem::Empty));
        assert_eq!(text_bytes("caf\u{e9}"), Err(NetworkTextProblem::NotAscii));
        let most = "x".repeat(MAX_RAW_MESSAGE_BYTES);
        assert_eq!(text_bytes(&most).map(|b| b.len()), Ok(most.len()));
        assert_eq!(text_bytes(&(most + "x")), Err(NetworkTextProblem::TooLong));
    }

    #[test]
    fn hex_is_pairs_in_either_case_with_blanks_only_between_them() {
        let bytes = Ok(vec![0x02, 0x41, 0x4F, 0x0D]);
        assert_eq!(hex_bytes("02 41 4f 0D"), bytes);
        assert_eq!(hex_bytes("02414F0d"), bytes);
        assert_eq!(hex_bytes("02\n41\t4F 0D\n"), bytes);
        // Any byte, unlike in a SysEx message.
        assert_eq!(hex_bytes("ff80"), Ok(vec![0xFF, 0x80]));
        assert_eq!(hex_bytes(" \n"), Err(NetworkTextProblem::Empty));
        assert_eq!(hex_bytes("0G"), Err(NetworkTextProblem::NotHex));
        assert_eq!(hex_bytes("0x41"), Err(NetworkTextProblem::NotHex));
        assert_eq!(hex_bytes("024"), Err(NetworkTextProblem::OddDigits));
        assert_eq!(hex_bytes("0 24 1"), Err(NetworkTextProblem::OddDigits));
        let most = "00".repeat(MAX_RAW_MESSAGE_BYTES);
        assert_eq!(hex_bytes(&most).map(|b| b.len()), Ok(MAX_RAW_MESSAGE_BYTES));
        assert_eq!(hex_bytes(&(most + "00")), Err(NetworkTextProblem::TooLong));
    }
}
