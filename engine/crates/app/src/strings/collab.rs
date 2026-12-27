// SPDX-License-Identifier: GPL-3.0-or-later

//! The words of working on one show from several computers: the Connect to Show window, the
//! Collaboration page, and a window on another computer's show.

use openlab_core::protocol::{ErrorBody, ErrorCode, RemoteEnd, RemoteLink, RemoteShowState};
use openlab_core::{CollabCode, CollabRights, FindState, FoundShow};

use crate::client::Failure;

// Connect to Show
pub const CONNECT_TITLE: &str = "Connect to Show";
pub const CONNECT_MENU: &str = "Connect to Show\u{2026}";
pub const LAUNCHER_DETAIL: &str = "Join one on another computer";
pub const CONNECT_BLOCKED: &str = "Connecting waits until no show here is in Show Mode.";
pub const LEAD: &str = "On the show computer, open Workspace Settings, Collaboration, and let other computers join. Choose its show or type its address, then the code it shows.";
pub const FOUND: &str = "Shows on this network";
pub const ADDRESS: &str = "IP Address:";
pub const ADDRESS_HINT: &str = "192.168.1.20";
pub const CODE: &str = "Code:";
pub const CODE_HINT: &str = "Required on first join";
pub const SHOW: &str = "Show:";
pub const SEVERAL: &str = "That computer shares several shows. Choose one and open it.";
pub const CONNECT: &str = "Connect";
pub const OPEN: &str = "Open";
pub const CLOSE: &str = "Close";
pub const RECENT: &str = "Previously joined";
pub const RECENT_NONE: &str = "No computers yet";
/// Beside the heading of the shows found.
pub const LOOK_AGAIN: &str = "Refresh";
pub const FORGET_HOST: &str = "Forget Computer";

/// In the place of the shows found, while there are none.
pub fn finding(state: FindState) -> &'static str {
    match state {
        FindState::Looking => "Looking for shows\u{2026}",
        FindState::NothingFound => {
            "No shows found. On the show computer, check that other computers may join and that it is on the same network as this one. Windows\u{2019} firewall must let openLab use the network, on both. A show that is not listed can still be joined by its address."
        }
        FindState::NoNetwork => "This computer is not on a network.",
        FindState::Unavailable => "This computer cannot look for shows now. Type the address.",
    }
}

/// Under a found show's name: where it is.
pub fn found_detail(show: &FoundShow) -> String {
    format!("{}, {}", show.computer, show.address)
}

/// What it says of itself that matters for joining it. Nothing is checked before the link is.
pub fn found_note(show: &FoundShow) -> Option<&'static str> {
    if show.other_version {
        Some("Another openLab version")
    } else if show.known {
        Some("Previously joined")
    } else {
        None
    }
}

/// A found show's row, as a screen reader names it.
pub fn found_spoken(show: &FoundShow) -> String {
    let mut spoken = format!("{}, {}", show.name, found_detail(show));
    if let Some(note) = found_note(show) {
        spoken = format!("{spoken}, {note}");
    }
    spoken
}

pub fn connecting(address: &str) -> String {
    format!("Connecting to {address}\u{2026}")
}

pub const GIVE_UP: &str = "Cancel";

/// While the operator of `host` is asked whether to let this computer in.
pub fn waiting(host: &str) -> String {
    format!("Requested access from {host}, awaiting reply\u{2026}")
}

/// Why the computer at `address` could not be joined.
pub fn join_refused(body: &ErrorBody, address: &str) -> Option<String> {
    let text = match body.code {
        ErrorCode::HostUnreachable => {
            return Some(format!(
                "No answer from {address}. Check that the show is open there, that other computers may join it, and that both are on the same network."
            ));
        }
        ErrorCode::BadRequest => {
            "That address or code cannot be right. An address reads like 192.168.1.20, a code has 8 digits. If the show computer shows one with letters, its openLab is older and has to be updated."
        }
        ErrorCode::Unsupported => {
            "This openLab cannot join other computers now. Close openLab and open it again."
        }
        ErrorCode::NoAccess => {
            "That computer does not let this one in: nothing is shared there now, or View is not ticked for this computer."
        }
        _ => return refused(body),
    };
    Some(text.to_owned())
}

// A window on another computer's show
pub const DROPPED: &str =
    "Not added: files dropped here are on this computer, not in the show\u{2019}s folder.";
pub const CLEAR_OUTSIDE: &str =
    "This file is outside the show\u{2019}s folder, so it could not be chosen again from here.";
pub const FILE_MISSING: &str = "Missing on the show computer.";
pub const FILE_UNSUPPORTED: &str = "Unplayable on the show computer.";
pub const NOT_KNOWN: &str =
    "Not done: what you pressed before was still on its way. See what stands by and press again.";
pub const HOTKEY: &str = "Cue hotkeys of this show work on the show computer only.";
pub const NEVER_SAVED: &str =
    "Not saved: this show has no file yet. Save it on the show computer first.";
pub const PASTE_FILES: &str =
    "These cues have files on another computer, so they cannot be pasted into this show.";

/// In the View menu of such a window.
pub const FOLLOW: &str = "Playhead Follows My Selection";

/// Who else has a cue selected, over its dots.
pub fn selected_by(names: &[&str]) -> String {
    format!("Selected by {}", names.join(", "))
}

/// The workspace's name in titles.
pub fn on_host(name: &str, host: &str) -> String {
    format!("{name} (on {host})")
}

/// The strip over the window: whose show it is, and how the link is.
pub fn strip(host: &str, state: Option<&RemoteShowState>) -> String {
    match state.map(|s| s.link) {
        None => format!("Joining {host}\u{2026}"),
        Some(RemoteLink::Connected) => format!("This show runs on {host}"),
        Some(_) => {
            format!("No connection to {host}. The show goes on there. Trying again\u{2026}")
        }
    }
}

/// The strip's tooltip: what it says whole, the address, and what Esc does here.
pub fn strip_tip(state: &str, address: &str) -> String {
    format!(
        "{state}\n{address}\nEsc in this window stops this show, if this computer has Control, and every show open on this computer."
    )
}

/// At the right of the strip while the show computer is in Show Mode.
pub const RIGHTS_SHOW_MODE: &str = "Show Mode: view only";

/// What may be done from here, at the right of the strip and in its menu.
pub fn rights(rights: CollabRights) -> &'static str {
    match (rights.edit, rights.control) {
        (false, false) => "View only",
        (true, false) => "View and edit",
        (false, true) => "View and control",
        (true, true) => "View, edit and control",
    }
}

/// Over them: `now` as the strip has it.
pub fn rights_tip(now: &str) -> String {
    format!(
        "{now}\nWhat can be done from this computer. Click to allow less, or again what the show computer allows."
    )
}

/// Why something is not done that the show computer allows and this window was told to leave.
pub fn given_up(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::NeedsEdit => {
            "Not changed: this window was set to fewer rights. Allow editing again at the right of this line."
        }
        _ => {
            "Not done: this window was set to fewer rights. Allow control again at the right of this line."
        }
    }
}
pub const SETTINGS_GIVEN_UP: &str = "This window was set to only view the show. Allow editing again at the top right of the show\u{2019}s window.";

/// Under the settings of a show on another computer: what of the page is that computer's.
pub const SETTINGS_PAGE_THEIRS: &str =
    "This page is about the show computer itself. It is changed there.";
pub const SETTINGS_DISK_THEIRS: &str = "Autosave, backups and copying files are about the show computer\u{2019}s disk and are set there.";
pub const SETTINGS_CAPTURE_THEIRS: &str =
    "Capture works only on the show computer. What you type here counts.";
pub const SETTINGS_DEVICES_THEIRS: &str =
    "The devices are the show computer\u{2019}s and are chosen there.";
pub const SETTINGS_DISPLAYS_THEIRS: &str =
    "The displays, monitors, guides and grids are the show computer\u{2019}s and are chosen there.";

/// Why none of a show's settings can be changed from here.
pub fn settings_locked(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::HostUnreachable => {
            "There is no connection to the show computer. These settings are as last seen."
        }
        ErrorCode::ShowModeViewOnly => {
            "The show computer is in Show Mode, so other computers can only read its settings."
        }
        _ => "This computer can only read these settings. Have Edit ticked on the show computer.",
    }
}

/// What `code` says when nothing else is known of it.
pub fn refused_for(code: ErrorCode) -> String {
    refused(&ErrorBody::new(code, String::new())).unwrap_or_default()
}

pub const FORGOTTEN: &str =
    "Not changed: that computer has been forgotten here. It can join again with a new code.";
pub const NEEDS_VIEW: &str = "Not changed: View was taken away meanwhile, and Edit and Control need it. Click again to give both.";

/// Why a computer's rights were not changed, or it was not forgotten.
pub fn guest_unchanged(failure: &Failure) -> String {
    match failure.code() {
        Some(ErrorCode::NotFound) => FORGOTTEN.to_owned(),
        Some(ErrorCode::BadRequest) => NEEDS_VIEW.to_owned(),
        _ => super::failure(failure),
    }
}

/// Why the show computer, or the link to it, refused; `None`: some other error.
pub fn refused(body: &ErrorBody) -> Option<String> {
    let text = match body.code {
        ErrorCode::HostOnly => "Only the show computer can do that.",
        ErrorCode::NoAccess => {
            "Not done: this computer needs View. Have it ticked on the show computer."
        }
        ErrorCode::NeedsEdit => {
            "Not changed: this computer needs Edit. Have it ticked on the show computer."
        }
        ErrorCode::NeedsControl => {
            "Not done: this computer needs Control. Have it ticked on the show computer."
        }
        ErrorCode::ShowModeViewOnly => {
            "Not done: the show computer is in Show Mode, and other computers only watch."
        }
        ErrorCode::AlreadyStarted => {
            "Not started again: somebody else had just pressed GO for that cue."
        }
        ErrorCode::GoOutdated => {
            "Not started: the list changed as you pressed GO. See what stands by and press it again."
        }
        ErrorCode::TooLate => "Not started: it reached the show computer too late.",
        ErrorCode::FileOutsideShow => {
            "Not changed: a file has to be in the show\u{2019}s own folder on the show computer."
        }
        ErrorCode::HostUnreachable => "Not done: there is no connection to the show computer.",
        ErrorCode::WrongCode => {
            "That code is not right. It may have been used or replaced: type the one the show computer shows now."
        }
        ErrorCode::CodeNeeded => {
            "Type the code the show computer shows. It is needed the first time, and again after this computer was forgotten there."
        }
        ErrorCode::NotLetIn => {
            "The show computer did not let this computer in. To ask again, type the new code it shows."
        }
        ErrorCode::NobodyAnswered => {
            "Nobody at the show computer answered, so this computer was not let in. To ask again, type the new code it shows."
        }
        ErrorCode::Cancelled => "Joining was given up.",
        ErrorCode::JoinLocked => "Too many wrong codes. Wait half a minute, then try again.",
        ErrorCode::HostChanged => {
            "Another computer than before answers at that address. If that is right, type the code it shows."
        }
        ErrorCode::OtherVersion => {
            return Some(format!(
                "The show computer has openLab {} and this one has {}. Both need the same version.",
                body.version.as_deref().unwrap_or("of another version"),
                env!("CARGO_PKG_VERSION")
            ));
        }
        ErrorCode::OutcomeUnknown => {
            "The connection dropped before the show computer answered: it may have been done or not."
        }
        _ => return None,
    };
    Some(text.to_owned())
}

/// Why another computer's show closed here by itself: a headline and what to do.
pub fn ended(show: &str, host: &str, reason: RemoteEnd) -> (String, String) {
    let detail = match reason {
        RemoteEnd::ShowClosed => format!("The show was closed on {host}."),
        RemoteEnd::AccessEnded => format!("{host} no longer lets this computer in."),
        RemoteEnd::Forgotten => {
            format!("{host} has forgotten this computer. Joining it again needs a new code.")
        }
        RemoteEnd::Unreachable => format!(
            "The connection to {host} did not come back. The show may still run there: connect to it again when it can be reached."
        ),
        RemoteEnd::HostChanged => {
            format!("Another computer than {host} answers at its address now.")
        }
        RemoteEnd::OtherVersion => format!("{host} has another version of openLab now."),
        RemoteEnd::Refused => format!("{host} takes no more computers now."),
        RemoteEnd::Replaced => format!("This computer has joined {host} again."),
    };
    (
        format!("\u{201c}{show}\u{201d} on {host} has closed here"),
        detail,
    )
}

// Choosing a file from the show folder
pub const FILES_NO_FOLDER: &str = "This show was never saved, so it has no folder to choose files from. Save it on the show computer first.";
pub const FILES_SEARCH: &str = "Search the files";
pub const FILES_COLUMNS: [&str; 3] = ["Name", "Folder", "Length"];
pub const FILES_CHOOSE: &str = "Choose";
pub const FILES_READING: &str = "Reading the show\u{2019}s folder\u{2026}";
pub const FILES_CHOOSING: &str = "Setting the file\u{2026}";
pub const FILES_NONE_AUDIO: &str = "The show\u{2019}s folder has no sound files.";
pub const FILES_NONE_VIDEO: &str = "The show\u{2019}s folder has no movies or pictures.";
pub const FILES_NONE_YET: &str = "The search was cut short before it found a file for this cue.";
pub const FILES_NO_MATCH: &str = "No file or folder has that in its name.";
pub const FILES_UNREADABLE: &str =
    "The show\u{2019}s folder could not be read. Check its disk on the show computer.";

/// `cue`: its number and name.
pub fn files_title(cue: &str) -> String {
    format!("Choose a File \u{2014} {cue}")
}

pub fn files_intro(host: &str) -> String {
    format!("Files in the show\u{2019}s folder on {host}")
}

pub fn files_count(count: usize) -> String {
    match count {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    }
}

/// `count`: the files found before the search ended.
pub fn files_cut(count: usize) -> String {
    if count == 0 {
        return "The show\u{2019}s folder is too large to search whole. Move the file to the top of that folder and choose again, or choose it on the show computer.".to_owned();
    }
    format!(
        "The first {count} files: the show\u{2019}s folder has more than can be listed here. Choose any other on the show computer."
    )
}

/// Why a file chosen from the list did not become the cue's.
pub fn file_not_chosen(failure: &crate::client::Failure) -> String {
    match failure.code() {
        Some(ErrorCode::FileOutsideShow) => {
            "Not changed: that file is no longer in the show\u{2019}s folder.".to_owned()
        }
        _ => super::failure(failure),
    }
}

// A delete nobody could undo
pub const DELETE_FINAL: &str = "Another computer can edit this show now, so this cannot be undone.";
pub const DELETE_LIST_FINAL: &str = "The list and all its cues will be deleted. Another computer can edit this show now, so this cannot be undone.";

pub fn delete_title(cues: usize) -> String {
    match cues {
        1 => "Delete this cue for good?".to_owned(),
        n => format!("Delete these {n} cues for good?"),
    }
}

// Forgetting a computer whose show is open here
pub const FORGET_OPEN_CONFIRM: &str = "Forget and Close";

pub fn forget_open_title(host: &str) -> String {
    format!("Forget \u{201c}{host}\u{201d}?")
}

/// `shows`: how many of its shows are open here.
pub fn forget_open_text(shows: usize) -> &'static str {
    match shows {
        1 => {
            "Its show is open here. The window closes; the show goes on there. Joining again needs a new code."
        }
        _ => {
            "Its shows are open here. Their windows close; the shows go on there. Joining again needs a new code."
        }
    }
}

// The Collaboration page
pub const PAGE: &str = "Collaboration";
pub const SHARE: &str = "Let other computers join this show";
pub const SHARE_NOTE: &str =
    "Allows openLab clients on the network to join shows running on this computer.";
pub const ASK_FIRST: &str = "Ask me before a new computer joins";
pub const ASK_NOTE: &str = "When enabled, clients must be let in manually";
pub const PAGE_ADDRESS: &str = "Address to type there:";
pub const PAGE_CODE: &str = "Code:";
pub const COMPUTERS: &str = "Computers";
pub const NOBODY: &str = "No computer has joined yet.";
pub const AWAY: &str = "Not here now";
pub const COL_NAME: &str = "Name";
pub const COL_PLACE: &str = "Connected from";
pub const VIEW: &str = "View";
pub const EDIT: &str = "Edit";
pub const CONTROL: &str = "Control";
pub const VIEW_TIP: &str =
    "Watch the show, and change cue notes and flags. Unticked, the computer cannot join.";
pub const EDIT_TIP: &str = "Change, add and delete cues, and save the show.";
pub const CONTROL_TIP: &str = "Start, pause and stop cues and move the playhead.";
pub const FORGET: &str = "Forget";
pub const FORGET_TIP: &str = "Lets the computer go. It needs a new code to come back.";
pub const UNSUPPORTED: &str =
    "Sharing is not available until openLab has been closed and opened again.";

// A new computer asks to join
pub const TURN_AWAY: &str = "Deny";
pub const LET_VIEW: &str = "Allow View";
pub const LET_EDIT: &str = "Allow View and Edit";
pub const LET_CONTROL: &str = "Allow Edit and Control";

/// Who asks: a computer's name and address, and how many `more` wait behind it.
pub fn asks(name: &str, address: &str, more: usize) -> String {
    format!("{name} ({address}) asks to join{}", waiting_too(more))
}

/// The same with no address, where there is no room for it.
pub fn asks_short(name: &str, more: usize) -> String {
    format!("{name} asks to join{}", waiting_too(more))
}

fn waiting_too(more: usize) -> String {
    match more {
        0 => String::new(),
        n => format!(", {n} more waiting"),
    }
}

pub fn asks_tip(asks: &str) -> String {
    format!("{asks}\nWithout an answer it is denied after five minutes.")
}

/// What a button that answers it does.
pub fn answer_tip(title: &str) -> &'static str {
    match title {
        TURN_AWAY => "It is not let in, and needs a new code to ask again.",
        LET_VIEW => "It may watch the show, and change cue notes and flags.",
        LET_EDIT => "It may also change, add and delete cues, and save the show.",
        _ => "It may also start, pause and stop cues and move the playhead.",
    }
}

/// Why nobody can join, and what to do about it. `why`: the engine's words, which name the port
/// when it cannot be had.
pub fn problem(why: &str) -> String {
    let after = why.split_once("port ").map_or("", |(_, rest)| rest);
    let digits = after.find(|c: char| !c.is_ascii_digit());
    let port = after.split_at(digits.unwrap_or(after.len())).0;
    if port.is_empty() {
        return format!("There is a problem with joining: {why}");
    }
    if why.contains("in use") {
        return format!(
            "Nobody can join: another program on this computer uses port {port}. Quit that program; openLab then tries again by itself."
        );
    }
    let reason = why.rsplit(": ").next().unwrap_or(why);
    let reason = reason.split(" (os error").next().unwrap_or(reason);
    format!(
        "Nobody can join: port {port} cannot be used ({reason}). Restart this computer if it stays so."
    )
}

/// `1234-5678`: a code is read and typed more easily in two halves.
pub fn code(code: &CollabCode) -> String {
    let code = code.as_str();
    match code.split_at_checked(4) {
        Some((a, b)) => format!("{a}-{b}"),
        None => code.to_owned(),
    }
}

/// How long the code shown is still good for: `9:05`.
pub fn code_time(seconds: u64) -> String {
    format!("Refreshes in {}:{:02}", seconds / 60, seconds % 60)
}

/// A tick of a computer's row, or its Forget button, as a screen reader names it.
pub fn of_computer(what: &str, name: &str) -> String {
    format!("{name}, {what}")
}
