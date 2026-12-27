// SPDX-License-Identifier: GPL-3.0-or-later

//! A show on another computer (NET-06, docs/protocol.md "Collaboration"): what may be done in it
//! from here, and why not. The show computer decides; what it is known to refuse is not sent, so
//! the operator is told at once and nothing asked for while the link is down can happen later.

use openlab_core::protocol::{
    ClientMessage, ErrorCode, RemoteLink, Request, RequestId, TransportAction,
};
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
        self.show_mode_there() || self.lacks(CollabRight::View).is_some()
    }

    /// The show is in Show Mode, by its document or by the rights that holds back: the two are told
    /// one after the other, and what is said between them is to be right too.
    pub fn show_mode_there(&self) -> bool {
        let remote = self.store.remote.as_ref();
        self.show_mode() || remote.is_some_and(|r| r.given.is_some())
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
            ErrorCode::ShowModeViewOnly => self.show_mode_there() && !self.link_down(),
            _ => true,
        }
    }

    /// What a refusal can rest on: compared before and after a message.
    pub(crate) fn standing(&self) -> (bool, bool, Option<(CollabRights, Option<CollabRights>)>) {
        let rights = self.store.remote.as_ref().map(|r| (r.rights, r.given));
        (self.show_mode(), self.link_down(), rights)
    }

    /// The last refusal goes once what it rests on is over, but never before it could be read: who
    /// pressed has to be told that nothing was done, however soon the link or the right is back.
    pub(crate) fn note_untrue_refusal(&mut self) {
        if self.refused_for.is_some_and(|code| !self.still_holds(code)) {
            self.refusal_over = true;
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
        // Rights told before the mode are no longer in force.
        let held_back = right != CollabRight::View && self.show_mode_there();
        if rights.allows(right) && !held_back {
            return None;
        }
        Some(match right {
            CollabRight::View => ErrorCode::NoAccess,
            _ if held_back => ErrorCode::ShowModeViewOnly,
            CollabRight::Edit => ErrorCode::NeedsEdit,
            CollabRight::Control => ErrorCode::NeedsControl,
        })
    }

    /// What the show computer gave this one, which Show Mode does not take away; `None` while that
    /// is not known.
    pub fn rights_given(&self) -> Option<CollabRights> {
        let remote = self.store.remote.as_ref().filter(|_| !self.link_down())?;
        Some(remote.allowed.or(remote.given).unwrap_or(remote.rights))
    }

    /// Of those, what was chosen here for now.
    pub fn rights_chosen(&self) -> Option<CollabRights> {
        let remote = self.store.remote.as_ref().filter(|_| !self.link_down())?;
        Some(remote.given.unwrap_or(remote.rights))
    }

    /// Whether what is refused with `code` is allowed there, and was given up in this window.
    pub(crate) fn gave_up(&self, code: ErrorCode) -> bool {
        let right = match code {
            ErrorCode::NeedsEdit => CollabRight::Edit,
            ErrorCode::NeedsControl => CollabRight::Control,
            _ => return false,
        };
        self.rights_given().is_some_and(|given| given.allows(right))
    }

    /// Why the show computer would refuse `message`, by the rule it judges it by.
    pub(crate) fn refusal_of(&self, message: &ClientMessage) -> Option<ErrorCode> {
        // For this computer's own engine, which keeps to it from then on.
        if let ClientMessage::Request { request, .. } = message
            && matches!(request, Request::SetRemoteRights { .. })
        {
            return None;
        }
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
            Some(CollabRight::View) if self.show_mode_there() && is_edit(message) => {
                Some(ErrorCode::ShowModeViewOnly)
            }
            Some(right) => self.lacks(right),
        }
    }

    /// Whether `request` is answered about this show: in another computer's, what is about that
    /// computer alone is not asked, and this one's own devices are never shown in its place.
    pub fn answers(&self, request: &Request) -> bool {
        let asked = ClientMessage::Request {
            id: RequestId(0),
            request: request.clone(),
        };
        !self.is_remote()
            || !self.link_down()
                && message_class(&asked, self.store.workspace())
                    .right()
                    .is_some()
    }

    /// Whether the playhead and the selection move together in this window: by the show's setting,
    /// so a click does here what it does on the show computer. In another computer's show only
    /// while cues may be run from here, and unless this window was told otherwise.
    pub fn locks_playhead(&self) -> bool {
        self.follows_selection() && self.control_refusal().is_none()
    }

    /// The same while cues may be run.
    pub fn follows_selection(&self) -> bool {
        let of_the_show = self.store.workspace().settings.lock_playhead;
        self.follows_here.unwrap_or(of_the_show)
    }

    /// Somebody at another computer is on this show, so who has what selected matters.
    pub fn others_here(&self) -> bool {
        if self.is_remote() {
            return !self.link_down();
        }
        let guests = self.store.collaboration.iter().flat_map(|c| &c.guests);
        guests.clone().any(|g| g.address.is_some())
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
