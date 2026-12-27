// SPDX-License-Identifier: GPL-3.0-or-later

//! File names as a person sees them in a file manager: their order, and which are hidden.

use std::cmp::Ordering;
use std::iter::Peekable;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// The order a file manager lists names in: whole numbers by their value (`2` before `10`), case
/// and accents only where nothing else differs, signs before digits before letters. Names that
/// differ are never equal.
pub fn file_name_order(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (letters(a), letters(b));
    loop {
        let order = match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return a.cmp(b),
            (Some(l), Some(r)) if l.is_ascii_digit() && r.is_ascii_digit() => {
                let (l, r) = (number(&mut left), number(&mut right));
                l.len().cmp(&r.len()).then_with(|| l.cmp(&r))
            }
            (l, r) => {
                left.next();
                right.next();
                l.map(rank).cmp(&r.map(rank))
            }
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

fn letters(name: &str) -> Peekable<impl Iterator<Item = char>> {
    name.nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .peekable()
}

/// The digits next in `name`, less the zeros they begin with: the longer is the larger number.
fn number(name: &mut Peekable<impl Iterator<Item = char>>) -> String {
    let mut digits = String::new();
    while let Some(digit) = name.next_if(char::is_ascii_digit) {
        if digit != '0' || !digits.is_empty() {
            digits.push(digit);
        }
    }
    digits
}

fn rank(c: char) -> (u8, char) {
    let class = if c.is_ascii_digit() {
        1
    } else {
        2 * u8::from(c.is_alphanumeric())
    };
    (class, c)
}

/// Whether a file is hidden: by a dot before its name, or by Windows' attribute for it or for
/// the system's own files (`attributes`; 0 elsewhere).
pub fn is_hidden_file(name: &str, attributes: u32) -> bool {
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    name.starts_with('.') || attributes & (HIDDEN | SYSTEM) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_in_the_order_a_file_manager_lists_them() {
        let listed = [
            "- intro.wav",
            "2 door.wav",
            "10 rain.wav",
            "99999999999999999999999.wav",
            "Act 1",
            "act 2",
            "Act 10",
            "Eclat 2.wav",
            "\u{c9}clat 3.wav",
            "Zoo.wav",
        ];
        // Each pair, both ways round: an order that is not one would stop a sort.
        for (i, a) in listed.iter().enumerate() {
            for (j, b) in listed.iter().enumerate() {
                assert_eq!(file_name_order(a, b), i.cmp(&j), "{a} {b}");
            }
        }
        // What differs only in case, accents or zeros keeps one order too.
        for (a, b) in [("a.wav", "A.wav"), ("e", "\u{e9}"), ("02", "2")] {
            assert!(file_name_order(a, b).is_ne());
            assert_eq!(file_name_order(a, b), file_name_order(b, a).reverse());
        }
        assert!(file_name_order("a1b2", "a01b10").is_lt());
        assert!(file_name_order("", "a").is_lt());
    }

    #[test]
    fn hidden_files_are_told_by_a_dot_or_by_windows_attributes() {
        // Archive, read only, hidden, system; the recycle bin is both of the last.
        for (name, attributes, hidden) in [
            ("a.wav", 0x20, false),
            ("a.wav", 0x21, false),
            ("a.wav", 0x22, true),
            ("a.wav", 0x24, true),
            ("$RECYCLE.BIN", 0x16, true),
            (".a.wav", 0x20, true),
        ] {
            assert_eq!(
                is_hidden_file(name, attributes),
                hidden,
                "{name} {attributes:x}"
            );
        }
    }
}
