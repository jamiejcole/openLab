// SPDX-License-Identifier: GPL-3.0-or-later

//! The name of a workspace template: the name of its file, so it must never be able to name
//! anything outside the Templates folder, on any platform openLab runs on.

use crate::media_path::normalize_nfc;

/// Longest template name, in characters.
pub const MAX_TEMPLATE_NAME_CHARS: usize = 100;
/// Longest template name, in bytes: a file name holds 255, and the extension and a save's
/// temporary suffix come on top.
pub const MAX_TEMPLATE_NAME_BYTES: usize = 200;

/// Characters that separate paths somewhere or look like one that does, and those Windows
/// refuses in a file name.
const REFUSED: &[char] = &[
    '/', '\\', ':', '<', '>', '"', '|', '?', '*', // real ones
    '\u{2044}', '\u{2215}', '\u{2216}', '\u{2236}', '\u{2571}', '\u{2572}', '\u{29F5}', '\u{29F8}',
    '\u{29F9}', '\u{A789}', '\u{FE68}', '\u{FF0F}', '\u{FF1A}', '\u{FF3C}', // look-alikes
    '\u{2028}', '\u{2029}', // line breaks that are not control characters
];

/// `name` in the spelling its file has (NFC), or why no template can be called that.
pub fn check_template_name(name: &str) -> Result<String, &'static str> {
    let name = normalize_nfc(name);
    if name.is_empty() {
        return Err("a template needs a name");
    }
    if name.len() > MAX_TEMPLATE_NAME_BYTES || name.chars().count() > MAX_TEMPLATE_NAME_CHARS {
        return Err("the name is too long");
    }
    if name.chars().any(|c| c.is_control() || REFUSED.contains(&c)) {
        return Err("the name has a character a file name cannot have");
    }
    if name.starts_with('.') {
        return Err("the name cannot start with a full stop");
    }
    if name.ends_with(['.', ' ']) {
        return Err("the name cannot end with a full stop or a space");
    }
    if is_reserved(&name) {
        return Err("Windows keeps that name for a device");
    }
    Ok(name)
}

/// Whether Windows opens a device for `name`, with or without an extension.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    ["COM", "LPT"].iter().any(|port| {
        stem.strip_prefix(port).is_some_and(|n| {
            let mut chars = n.chars();
            matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        })
    })
}

/// What two names of one template share: case and Unicode form are ignored, as the file
/// systems of macOS and Windows ignore them.
pub fn template_key(name: &str) -> String {
    normalize_nfc(name).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_could_leave_the_folder_is_refused() {
        for name in [
            "",
            ".",
            "..",
            "../x",
            "..\\x",
            "/etc/passwd",
            "C:\\x",
            "a/b",
            "a\u{2215}b",
            "a\u{FF0F}b",
            "a\u{FF3C}b",
            "a:stream",
            ".hidden",
            "trailing.",
            "trailing ",
            "nul",
            "Nul.txt",
            "COM1",
            "lpt9 .x",
            "com¹",
            "a\0b",
            "a\nb",
            "a\u{2028}b",
        ] {
            assert!(check_template_name(name).is_err(), "{name:?}");
        }
        assert!(check_template_name(&"x".repeat(101)).is_err());
        assert!(check_template_name(&"界".repeat(70)).is_err(), "210 bytes");
    }

    #[test]
    fn ordinary_names_pass_and_case_and_form_name_one_template() {
        for name in ["Tour", "Panto 2027 (v2)", "com10", "Console", "a.b", " x"] {
            assert_eq!(check_template_name(name).as_deref(), Ok(name));
        }
        assert!(check_template_name(&"x".repeat(100)).is_ok());
        assert_eq!(check_template_name("Cafe\u{301}").as_deref(), Ok("Café"));
        assert_eq!(template_key("CAFÉ"), template_key("cafe\u{301}"));
    }
}
