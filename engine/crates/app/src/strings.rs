// SPDX-License-Identifier: GPL-3.0-or-later

//! Every word the app shows, in one place. Our own words: names are like the macOS app's.

use openlab_core::protocol::ErrorCode;

use crate::client::Failure;
use crate::supervisor::{Alarm, CannotStart};

pub const APP_NAME: &str = "openLab";

// Taking workspaces up again after the engine went
pub const REATTACH_NO_AUTOSAVE: &str =
    "It was never saved and has no autosave, so there is nothing to reopen.";
pub const REATTACH_NOT_OPENED: &str =
    "The engine did not open it. Try opening it again with File > Open.";

/// Why something did not work, as a sentence.
pub fn failure(failure: &Failure) -> String {
    let words = match failure {
        Failure::NotConnected | Failure::Disconnected => {
            "openLab cannot reach its engine right now. Wait for it to restart, then try again."
        }
        Failure::ShowMode => "Cues cannot be edited in Show Mode.",
        Failure::Timeout => "The engine did not answer in time. Try again in a moment.",
        Failure::Unreadable(_) => {
            "Something unexpected went wrong. Try again; if it keeps happening, check the log."
        }
        Failure::Engine(body) => match body.code {
            ErrorCode::NotFound => "The file cannot be found. It may have been moved or deleted.",
            ErrorCode::AlreadyOpen => "That workspace is already open.",
            ErrorCode::Io => {
                "A file could not be read or written. Check that the drive is connected, then try again."
            }
            ErrorCode::BadShowFile => {
                "The file is damaged or is not an openLab workspace. Open a backup copy if you have one, or look in File > Recover Autosaves."
            }
            ErrorCode::ShowFileTooNew => {
                "It was saved by a newer version of openLab. Update openLab, then open it again."
            }
            // The engine says why in words meant to be read.
            ErrorCode::CommandRefused => return format!("That was refused: {}.", body.message),
            _ => {
                "Something unexpected went wrong. Try again; if it keeps happening, check the log."
            }
        },
    };
    words.to_owned()
}

/// An alarm's headline and what it means.
pub fn alarm(alarm: &Alarm) -> (&'static str, String) {
    match alarm {
        Alarm::EngineStopped { crashed } => (
            if *crashed {
                "The engine crashed"
            } else {
                "The engine stopped"
            },
            "The cues that were playing have stopped. openLab is starting a new engine and reopening your workspaces. Check the cue list before the next GO.".to_owned(),
        ),
        Alarm::NotResponding => (
            "The engine is not responding",
            "The engine is not answering, but it was not stopped: sound may still be playing. Wait a moment. If it stays stuck, end openlab-engine in Task Manager and open openLab again.".to_owned(),
        ),
        Alarm::NewEngineNotAnswering => (
            "The engine is not responding",
            "A new engine has started but is not answering. Nothing is playing on it. If it stays silent, openLab will stop it and start another.".to_owned(),
        ),
        Alarm::StartTimedOut => (
            "The engine could not be started",
            "The engine did not start in time. openLab is stopping it and trying again.".to_owned(),
        ),
        Alarm::StillStopping => (
            "The engine is still shutting down",
            "The old engine is still closing. openLab will start a new one as soon as it is done. If it stays stuck, end openlab-engine in Task Manager.".to_owned(),
        ),
        Alarm::CannotStart(why) => (
            "The engine could not be started",
            match why {
                CannotStart::Version => "The engine does not match this copy of openLab, so no show can play. Reinstall openLab.".to_owned(),
                CannotStart::CrashLoop => "The engine keeps stopping, so nothing can play. openLab will try again in a minute. If it keeps happening, restart the computer.".to_owned(),
                CannotStart::Missing => "The engine program, openlab-engine, is not beside the app. Reinstall openLab.".to_owned(),
                CannotStart::Spawn(error) => format!("The engine program could not be started: {error}. Close openLab and open it again."),
                CannotStart::Unkillable => "openLab could not stop an engine that is not answering, so it cannot start a new one. Sound may still be playing from it. Restart the computer when the show allows.".to_owned(),
            },
        ),
    }
}
