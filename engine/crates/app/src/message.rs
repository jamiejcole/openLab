// SPDX-License-Identifier: GPL-3.0-or-later

//! A Network cue's message as one line of text: the OSC address, then its arguments with spaces
//! between. Digits are a whole number, digits with a point a fraction, text in double quotes a
//! text that may hold spaces, `\T` and `\F` true and false.

use openlab_core::OscArg;

use crate::strings;

/// The address and arguments a line means. The address is not checked here: the engine takes a
/// bad one and shows the cue broken.
pub fn parse(line: &str) -> Result<(String, Vec<OscArg>), &'static str> {
    let mut address = None;
    let mut args = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let (word, quoted, after) = match rest.strip_prefix('"') {
            Some(inside) => {
                let (word, after) = unquote(inside).ok_or(strings::BAD_MESSAGE)?;
                (word, true, after)
            }
            None => {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let (word, after) = rest.split_at(end);
                (word.to_owned(), false, after)
            }
        };
        rest = after.trim_start();
        if address.is_none() {
            address = Some(word);
        } else {
            args.push(argument(word, quoted)?);
        }
    }
    Ok((address.unwrap_or_default(), args))
}

/// The text up to the closing quote, and what follows it.
fn unquote(inside: &str) -> Option<(String, &str)> {
    let mut word = String::new();
    let mut chars = inside.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((word, inside.get(at + 1..)?)),
            '\\' => match chars.next_if(|(_, next)| matches!(next, '"' | '\\')) {
                Some((_, next)) => word.push(next),
                None => word.push(c),
            },
            _ => word.push(c),
        }
    }
    None
}

fn argument(word: String, quoted: bool) -> Result<OscArg, &'static str> {
    if quoted {
        return Ok(OscArg::String { value: word });
    }
    match word.as_str() {
        "\\T" => return Ok(OscArg::Bool { value: true }),
        "\\F" => return Ok(OscArg::Bool { value: false }),
        // OSC's impulse and nil, which the engine does not send.
        "\\I" | "\\N" => return Err(strings::BAD_MESSAGE),
        _ => {}
    }
    if is_whole(&word)
        && let Ok(value) = word.parse()
    {
        return Ok(OscArg::Int { value });
    }
    if is_fraction(&word)
        && let Some(value) = word.parse::<f32>().ok().filter(|v| v.is_finite())
    {
        return Ok(OscArg::Float { value });
    }
    Ok(OscArg::String { value: word })
}

fn digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

fn is_whole(word: &str) -> bool {
    let word = word.strip_prefix('-').unwrap_or(word);
    !word.is_empty() && digits(word)
}

fn is_fraction(word: &str) -> bool {
    let word = word.strip_prefix('-').unwrap_or(word);
    word.split_once('.')
        .is_some_and(|(a, b)| digits(a) && digits(b) && !(a.is_empty() && b.is_empty()))
}

/// The line that means a message, so that parsing it gives the message back.
pub fn format(address: &str, args: &[OscArg]) -> String {
    let odd = address.contains(char::is_whitespace) || address.contains('"');
    let mut line = if odd || address.is_empty() && !args.is_empty() {
        quote(address)
    } else {
        address.to_owned()
    };
    for arg in args {
        line.push(' ');
        match arg {
            OscArg::Int { value } => line.push_str(&value.to_string()),
            OscArg::Float { value } => {
                // The shortest digits that read back as the same number, never with an exponent.
                let text = value.to_string();
                line.push_str(&text);
                if !text.contains('.') {
                    line.push_str(".0");
                }
            }
            OscArg::Bool { value } => line.push_str(if *value { "\\T" } else { "\\F" }),
            OscArg::String { value } => {
                let plain = !value.is_empty()
                    && !value.contains(char::is_whitespace)
                    && !value.contains('"')
                    && !value.starts_with('\\')
                    && !is_whole(value)
                    && !is_fraction(value);
                if plain {
                    line.push_str(value);
                } else {
                    line.push_str(&quote(value));
                }
            }
        }
    }
    line
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_typed_message_reads_as_typed_arguments_and_shows_the_same_again() {
        let text = |value: &str| OscArg::String {
            value: value.to_owned(),
        };
        let line = r#"/cue/5 go 3 -2 1.5 "two words" "say \"hi\"" "7" \T \F 99999999999"#;
        let (address, args) = parse(line).unwrap();
        assert_eq!(address, "/cue/5");
        assert_eq!(
            args,
            [
                text("go"),
                OscArg::Int { value: 3 },
                OscArg::Int { value: -2 },
                OscArg::Float { value: 1.5 },
                text("two words"),
                text("say \"hi\""),
                text("7"),
                OscArg::Bool { value: true },
                OscArg::Bool { value: false },
                text("99999999999"),
            ]
        );
        assert_eq!(parse(&format(&address, &args)).unwrap(), (address, args));
        for value in [1.0e-7, 3.0e20, 0.1] {
            let args = vec![OscArg::Float { value }];
            assert_eq!(parse(&format("", &args)).unwrap(), (String::new(), args));
        }
        assert!(parse("/a \"open").is_err());
        assert!(parse("/a \\N").is_err());
        assert_eq!(parse("  ").unwrap(), (String::new(), Vec::new()));
    }
}
