// SPDX-License-Identifier: GPL-3.0-or-later

//! What is said of newer versions of openLab.

pub const TELL: &str = "Tell me when a newer openLab is out";
pub const TELL_NOTE: &str = "Looks at most once a day, soon after openLab starts and never during a show, at the public list of releases on GitHub. Nothing but the app\u{2019}s name is sent, and nothing is downloaded.";
pub const LOOK: &str = "Look for a Newer Version...";

pub fn is_out(version: &str) -> String {
    format!("openLab {version} is out")
}

pub const OPEN_PAGE: &str = "Open Its Page";
pub const LEAVE_OUT: &str = "Leave This One Out";
pub const NOT_NOW: &str = "Not Now";

pub const LOOKING: &str = "Looking for a newer version";
pub const LOOKING_NOTE: &str = "This takes ten seconds at most.";
pub const NEWEST: &str = "No newer version is out";
pub const UNKNOWN: &str = "Could not look for a newer version";
pub const UNKNOWN_NOTE: &str = "The list of releases could not be read. This computer may not be online. Nothing in openLab needs it to be.";

pub fn newer_note(own: &str) -> String {
    format!("This is openLab {own}. The newer version is not downloaded or installed by itself.")
}

pub fn newest_note(own: &str) -> String {
    format!("This is openLab {own}.")
}

pub const NOT_OPENED: &str = "The page was not opened";

pub fn not_opened(page: &str, why: &dyn std::fmt::Display) -> String {
    format!("{page} could not be opened in the browser: {why}")
}
