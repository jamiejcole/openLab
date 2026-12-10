// SPDX-License-Identifier: GPL-3.0-or-later

//! The plain-text OSC port: one datagram holding one line of text, `/address arg arg`, is read as
//! the OSC message it spells. Socket-free; the listener turns the answer into an ordinary OSC
//! datagram and hands it to the same path a datagram on the OSC port takes, so passcodes,
//! sessions, replies and every limit are the OSC port's own.
//!
//! The rules are those of a Network cue's message box: the address, then arguments separated by
//! white space; digits are an int, digits with a point a float, text in double quotes a string
//! (quotes keep spaces; a backslash before a quote or backslash is that character), `\T` and `\F`
//! booleans. Anything else bare is a string.

use rosc::{OscMessage, OscType};

use super::MAX_ADDRESS_BYTES;

/// Most arguments one line may carry (a Network cue's limit, so a line is one small datagram).
pub const MAX_TEXT_ARGS: usize = 32;
/// Longest string argument, bytes.
pub const MAX_TEXT_STRING_BYTES: usize = 4096;

/// Why a datagram is not a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextError {
    Empty,
    NotUtf8,
    /// The address does not start with `/`.
    NoAddress,
    /// The address is longer than [`MAX_ADDRESS_BYTES`] or has a control character.
    BadAddress,
    UnterminatedQuote,
    /// `\I`, `\N` or another backslash word.
    UnsupportedArgument,
    TooManyArgs,
    StringTooLong,
}

impl TextError {
    /// What the show log says (the line itself is never logged: it may carry a passcode).
    pub fn describe(self) -> &'static str {
        match self {
            Self::Empty => "an empty datagram",
            Self::NotUtf8 => "bytes that are not text",
            Self::NoAddress => "a line that does not start with /",
            Self::BadAddress => "an address that is too long or has control characters",
            Self::UnterminatedQuote => "a quote that is never closed",
            Self::UnsupportedArgument => "an argument type that cannot be sent as text",
            Self::TooManyArgs => "too many arguments",
            Self::StringTooLong => "a string argument that is too long",
        }
    }
}

struct Token {
    text: String,
    quoted: bool,
}

/// Splits `line` into tokens: quoted strings keep their spaces, anything else ends at white
/// space.
fn tokens(line: &str) -> Result<Vec<Token>, TextError> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(first) = chars.peek().copied() else {
            return Ok(out);
        };
        let mut text = String::new();
        if first == '"' {
            chars.next();
            let mut closed = false;
            while let Some(c) = chars.next() {
                match c {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' if matches!(chars.peek(), Some('"' | '\\')) => {
                        text.extend(chars.next());
                    }
                    c => text.push(c),
                }
                if text.len() > MAX_TEXT_STRING_BYTES {
                    return Err(TextError::StringTooLong);
                }
            }
            if !closed {
                return Err(TextError::UnterminatedQuote);
            }
            out.push(Token { text, quoted: true });
        } else {
            while let Some(c) = chars.peek().copied() {
                if c.is_whitespace() {
                    break;
                }
                text.push(c);
                chars.next();
            }
            out.push(Token {
                text,
                quoted: false,
            });
        }
        // The address is checked by its own limit; arguments by the count and string size.
        if out.len() > MAX_TEXT_ARGS + 1 {
            return Err(TextError::TooManyArgs);
        }
    }
}

fn is_integer(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_float(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    match body.split_once('.') {
        Some((a, b)) => {
            !(a.is_empty() && b.is_empty())
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
        }
        None => false,
    }
}

/// Reads one datagram as an OSC message.
pub fn parse_text(bytes: &[u8]) -> Result<OscMessage, TextError> {
    let line = std::str::from_utf8(bytes).map_err(|_| TextError::NotUtf8)?;
    if line.trim().is_empty() {
        return Err(TextError::Empty);
    }
    let mut tokens = tokens(line)?.into_iter();
    let head = tokens.next().ok_or(TextError::Empty)?;
    if head.quoted || !head.text.starts_with('/') {
        return Err(TextError::NoAddress);
    }
    if head.text.len() > MAX_ADDRESS_BYTES || head.text.chars().any(char::is_control) {
        return Err(TextError::BadAddress);
    }
    let mut args = Vec::new();
    for token in tokens {
        if args.len() >= MAX_TEXT_ARGS {
            return Err(TextError::TooManyArgs);
        }
        let text = token.text;
        let arg = if token.quoted {
            OscType::String(text)
        } else if text == "\\T" || text == "\\F" {
            OscType::Bool(text == "\\T")
        } else if text.starts_with('\\') && text.len() == 2 {
            return Err(TextError::UnsupportedArgument);
        } else if is_integer(&text)
            && let Ok(n) = text.parse::<i32>()
        {
            OscType::Int(n)
        } else if is_float(&text)
            && let Ok(f) = text.parse::<f32>()
            && f.is_finite()
        {
            OscType::Float(f)
        } else {
            // Includes an integer too big for 32 bits: kept as typed, not changed.
            OscType::String(text)
        };
        if let OscType::String(s) = &arg
            && s.len() > MAX_TEXT_STRING_BYTES
        {
            return Err(TextError::StringTooLong);
        }
        args.push(arg);
    }
    Ok(OscMessage {
        addr: head.text,
        args,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(text: &str) -> OscMessage {
        parse_text(text.as_bytes()).unwrap()
    }

    #[test]
    fn a_bare_address_is_a_message_with_no_arguments() {
        assert_eq!(msg("/cue/selected/start").addr, "/cue/selected/start");
        assert!(msg("  /go\r\n").args.is_empty());
    }

    #[test]
    fn arguments_follow_the_network_cue_rules() {
        let m = msg(r#"/cue/1/name "Door slam" 7 -3 2.5 .5 \T \F word 99999999999"#);
        assert_eq!(
            m.args,
            vec![
                OscType::String("Door slam".into()),
                OscType::Int(7),
                OscType::Int(-3),
                OscType::Float(2.5),
                OscType::Float(0.5),
                OscType::Bool(true),
                OscType::Bool(false),
                OscType::String("word".into()),
                OscType::String("99999999999".into()),
            ]
        );
        assert_eq!(
            msg(r#"/x "say \"hi\" \\ done""#).args,
            vec![OscType::String(r#"say "hi" \ done"#.into())]
        );
        // A quoted number is a string.
        assert_eq!(msg(r#"/x "7""#).args, vec![OscType::String("7".into())]);
    }

    #[test]
    fn what_is_not_a_line_is_refused_with_its_reason() {
        let err = |bytes: &[u8]| parse_text(bytes).unwrap_err();
        assert_eq!(err(b""), TextError::Empty);
        assert_eq!(err(b" \r\n"), TextError::Empty);
        assert_eq!(err(&[0xFF, 0xFE, 0x00]), TextError::NotUtf8);
        assert_eq!(err(b"go"), TextError::NoAddress);
        assert_eq!(err(b"\"/go\""), TextError::NoAddress);
        assert_eq!(err(b"/x \"open"), TextError::UnterminatedQuote);
        assert_eq!(err(b"/x \\I"), TextError::UnsupportedArgument);
        assert_eq!(err(b"/a\x01b"), TextError::BadAddress);
        let long = format!("/{}", "a".repeat(MAX_ADDRESS_BYTES));
        assert_eq!(err(long.as_bytes()), TextError::BadAddress);
        let many = format!("/x{}", " 1".repeat(MAX_TEXT_ARGS + 1));
        assert_eq!(err(many.as_bytes()), TextError::TooManyArgs);
        let big = format!("/x \"{}\"", "a".repeat(MAX_TEXT_STRING_BYTES + 1));
        assert_eq!(err(big.as_bytes()), TextError::StringTooLong);
        let bare = format!("/x {}", "a".repeat(MAX_TEXT_STRING_BYTES + 1));
        assert_eq!(err(bare.as_bytes()), TextError::StringTooLong);
    }

    proptest::proptest! {
        /// Any bytes are a message or a refusal, and a message always encodes (so what the
        /// listener hands on is a datagram the OSC path can decode again).
        #[test]
        fn any_bytes_are_a_message_or_a_refusal(bytes in proptest::collection::vec(0u8..=255, 0..600)) {
            if let Ok(message) = parse_text(&bytes) {
                let encoded = super::super::encode_message(&message).unwrap();
                let decoded = super::super::decode_packet(&encoded).unwrap();
                proptest::prop_assert_eq!(decoded.len(), 1);
            }
        }
    }

    #[test]
    fn a_64_kib_datagram_of_junk_is_refused_not_hung() {
        let junk = vec![b'z'; 64 * 1024];
        assert_eq!(parse_text(&junk).unwrap_err(), TextError::NoAddress);
        let slashes = format!("/{}", "x ".repeat(32 * 1024));
        assert_eq!(
            parse_text(slashes.as_bytes()).unwrap_err(),
            TextError::TooManyArgs
        );
    }
}
