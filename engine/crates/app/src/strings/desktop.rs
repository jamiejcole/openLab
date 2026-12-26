// SPDX-License-Identifier: GPL-3.0-or-later

//! The words about this computer's desktops.

pub const NOT_NOTED: &str =
    "The desktops are left as they are: their pictures could not be noted first.";
pub const NO_ANSWER: &str = "The desktop pictures cannot be reached. Try again.";
pub const NOT_BLACK: &str = "The desktops were not turned black: Windows refused.";
pub const NOT_BACK: &str = "The desktop pictures were not put back: Windows refused.";

pub fn lost(displays: &[String]) -> String {
    format!(
        "Put back, but the picture's file is gone, so the desktop may show only its colour: {}.",
        displays.join(", ")
    )
}

pub fn still_black(displays: &[String]) -> String {
    format!(
        "Desktop still black, since its picture is gone: {}.",
        displays.join(", ")
    )
}

pub fn numbered(at: usize) -> String {
    format!("Display {at}")
}
