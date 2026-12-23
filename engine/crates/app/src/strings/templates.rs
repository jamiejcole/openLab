// SPDX-License-Identifier: GPL-3.0-or-later

//! The workspace templates' words, the macOS app's.

use openlab_core::protocol::ErrorCode;

use crate::client::Failure;

pub const BLANK: &str = "Empty Workspace";
pub const MARK_DEFAULT: &str = "(Default)";
pub const MARK_INVALID: &str = "(Unusable)";
/// The default's file is gone, on the settings page.
pub const MARK_GONE: &str = "(Not Found)";
pub const NEW_TITLE: &str = "New Copy of a Template";
pub const MANAGE_TITLE: &str = "Organize Templates";
pub const SAVE_TITLE: &str = "Save Workspace as Template";
pub const SAVE_REPLACE: &str = "Pick a template to replace:";
pub const SAVE_CAPTION: &str = "Or type a new name:";
pub const NAME: &str = "Name:";
pub const SELECT: &str = "Create";
pub const DONE: &str = "Done";
pub const SET_DEFAULT: &str = "Make Default";
pub const RENAME: &str = "Rename";
/// The rename box's field, for a screen reader: the box shows no words by it.
pub const NEW_NAME: &str = "New name";
pub const DELETE_TITLE: &str = "Delete this template?";
pub const REPLACE: &str = "Replace";
pub const REPLACE_TITLE: &str = "Replace this template?";
pub const ERROR_EDIT: &str = "What is typed in the workspace window was refused, so no template was saved. Cancel to correct it.";

pub const LAUNCHER_TAB: &str = "Templates";
pub const LAUNCHER_MANAGE: &str = "Organize\u{2026}";
pub const LAUNCHER_CREATE: &str = "Open a New Copy";
pub const LAUNCHER_OPEN: &str = "Open Selected";

pub const REVEAL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in Explorer"
};
pub const EXPORT: &str = "Export a Copy\u{2026}";
pub const EXPORT_TITLE: &str = "The template was not copied";
pub const EXPORT_OPEN: &str = "That file is open in openLab. Choose another name for the copy.";

/// What New says it does before the templates are known.
pub const LAUNCHER_NEW_UNKNOWN: &str = "Start a new show";

pub const PAGE: &str = "Saved Templates";
pub const PAGE_NOTE: &str = "A new workspace can start as a copy of a saved template.";
pub const PAGE_MANAGE: &str = "Organize Saved Templates\u{2026}";

/// What New starts from, in the launcher.
pub fn copy_of(name: &str) -> String {
    format!("A copy of \u{201c}{name}\u{201d}")
}

/// The settings page's line that names the default.
pub fn default_is(name: &str) -> String {
    format!("Default template: {name}")
}

pub fn export_failed(why: &str) -> String {
    format!("The copy was not saved: {why}")
}

pub fn rename_title(name: &str) -> String {
    format!("Rename {name}")
}

pub fn delete_text(name: &str) -> String {
    format!("\u{201c}{name}\u{201d} will be removed from this computer. This cannot be undone.")
}

pub fn replace_text(name: &str) -> String {
    format!(
        "A template called \u{201c}{name}\u{201d} is already saved. Replacing it cannot be undone."
    )
}

/// Why a template was not opened, saved, renamed, deleted or made the default.
pub fn failure(failure: &Failure) -> String {
    let Failure::Engine(body) = failure else {
        return super::failure(failure);
    };
    match body.code {
        ErrorCode::AlreadyExists => "A template with that name already exists.".into(),
        ErrorCode::AlreadyOpen => {
            "That template file is open or being saved. Close it, then try again.".into()
        }
        ErrorCode::NotFound => "That template is no longer there.".into(),
        ErrorCode::BadShowFile => "That template is damaged and cannot be opened.".into(),
        // The engine's sentence says what is wrong with the name.
        ErrorCode::BadRequest => format!(
            "That name cannot be used. {}",
            super::problems::engine_sentence(&body.message)
        ),
        _ => super::failure(failure),
    }
}
