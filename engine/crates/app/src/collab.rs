// SPDX-License-Identifier: GPL-3.0-or-later

//! A show on another computer (NET-06, docs/protocol.md "Collaboration"): what may be done in it
//! from here, and why not. The show computer decides; what it is known to refuse is not sent, so
//! the operator is told at once and nothing asked for while the link is down can happen later.

use openlab_core::protocol::{ClientMessage, ErrorCode, RemoteLink, TransportAction};
use openlab_core::{CollabRight, CollabRights, message_class};

use crate::client::Doc;

impl Doc {
    /// The show is another computer's.
    pub fn is_remote(&self) -> bool {
        self.store.host.is_some()
    }

    /// Cues cannot be edited now: Show Mode, or another computer's show that does not allow it.
    pub fn edit_locked(&self) -> bool {
        self.show_mode() || self.edit_refusal().is_some()
    }

    /// Nor can notes and flags, which View alone allows in another computer's show.
    pub fn notes_locked(&self) -> bool {
        self.show_mode() || self.lacks(CollabRight::View).is_some()
    }

    /// Why no cue can be edited here; `None`: they can, as ever in a show of ours.
    pub fn edit_refusal(&self) -> Option<ErrorCode> {
        self.lacks(CollabRight::Edit)
    }

    /// Why nothing can be started, stopped or moved to here; `None`: it can.
    pub fn control_refusal(&self) -> Option<ErrorCode> {
        self.lacks(CollabRight::Control)
    }

    /// The show computer cannot be reached, or has not said yet what is allowed.
    pub fn link_down(&self) -> bool {
        let remote = self.store.remote.as_ref();
        self.is_remote() && remote.is_none_or(|r| r.link != RemoteLink::Connected)
    }

    /// Whether what a refusal rests on is still so, now that the rights, the link or the show's
    /// mode may have changed. One that tells what happened to a single press (too late, a file)
    /// stays true.
    fn still_holds(&self, code: ErrorCode) -> bool {
        match code {
            ErrorCode::HostUnreachable => self.link_down(),
            ErrorCode::NeedsEdit => self.edit_refusal() == Some(code),
            ErrorCode::NeedsControl => self.control_refusal() == Some(code),
            ErrorCode::NoAccess => self.lacks(CollabRight::View).is_some(),
            ErrorCode::ShowModeViewOnly => self.show_mode() && !self.link_down(),
            _ => true,
        }
    }

    /// What a refusal can rest on: compared before and after a message.
    pub(crate) fn standing(&self) -> (bool, bool, Option<CollabRights>) {
        let rights = self.store.remote.as_ref().map(|r| r.rights);
        (self.show_mode(), self.link_down(), rights)
    }

    /// Lets the last refusal go once it is no longer true.
    pub(crate) fn drop_untrue_refusal(&mut self) {
        if self.refused_for.is_some_and(|code| !self.still_holds(code)) {
            self.refused = None;
            self.refused_for = None;
        }
    }

    fn lacks(&self, right: CollabRight) -> Option<ErrorCode> {
        if !self.is_remote() {
            return None;
        }
        if self.link_down() {
            return Some(ErrorCode::HostUnreachable);
        }
        let rights = self.store.remote.as_ref()?.rights;
        if rights.allows(right) {
            return None;
        }
        Some(match right {
            CollabRight::View => ErrorCode::NoAccess,
            _ if self.show_mode() => ErrorCode::ShowModeViewOnly,
            CollabRight::Edit => ErrorCode::NeedsEdit,
            CollabRight::Control => ErrorCode::NeedsControl,
        })
    }

    /// Why the show computer would refuse `message`, by the rule it judges it by.
    pub(crate) fn refusal_of(&self, message: &ClientMessage) -> Option<ErrorCode> {
        if self.link_down() {
            return Some(ErrorCode::HostUnreachable);
        }
        // The end of a press that was allowed is for the show computer to judge: it knows what is
        // held.
        if let ClientMessage::Transport { action, .. } = message
            && matches!(
                action,
                TransportAction::TriggerReleased { .. }
                    | TransportAction::ListTriggerReleased { .. }
            )
        {
            return None;
        }
        match message_class(message, self.store.workspace()).right() {
            None => Some(ErrorCode::HostOnly),
            // In Show Mode the notes are locked too, as they are on the show computer.
            Some(CollabRight::View) if self.show_mode() && is_edit(message) => {
                Some(ErrorCode::ShowModeViewOnly)
            }
            Some(right) => self.lacks(right),
        }
    }

    /// Another person can edit this show now, so what is deleted cannot be undone for sure. In
    /// another computer's show its own operator always can.
    pub fn shares_editing(&self) -> bool {
        let guests = self.store.collaboration.iter().flat_map(|c| &c.guests);
        self.is_remote() || guests.clone().any(|g| g.address.is_some() && g.rights.edit)
    }
}

fn is_edit(message: &ClientMessage) -> bool {
    matches!(message, ClientMessage::Command { .. })
}

/// A file of another computer's show as it can be shown here: what is outside the show folder
/// comes as `:/` and its name.
pub fn file_name(media: &str) -> &str {
    media.strip_prefix(":/").unwrap_or(media)
}

/// Whether that is a file outside the show folder, of which only the name was told.
pub fn is_outside(media: &str) -> bool {
    media.starts_with(":/")
}
