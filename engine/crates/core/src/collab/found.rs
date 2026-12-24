// SPDX-License-Identifier: GPL-3.0-or-later

//! Shows other computers announce on the local network. An announcement proves nothing: it only
//! saves typing an address. Who answers there is settled by the link, with the code or the key.

use serde::{Deserialize, Serialize};

/// What a shared show is announced as: 48 lower-case hex digits, worked out from the show and its
/// computer's public key. No secret. It names no show by itself, but a computer that has joined
/// that show computer before can tell from it that the announcement claims to be that one's.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ShowTag(String);

impl ShowTag {
    pub const BYTES: usize = 24;

    pub fn from_bytes(bytes: [u8; Self::BYTES]) -> Self {
        Self(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ShowTag {
    type Error = &'static str;
    fn try_from(text: String) -> Result<Self, Self::Error> {
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if text.len() == 2 * Self::BYTES && text.bytes().all(hex) {
            Ok(Self(text))
        } else {
            Err("not a show's tag")
        }
    }
}

impl From<ShowTag> for String {
    fn from(tag: ShowTag) -> Self {
        tag.0
    }
}

/// A show found on the local network, as its computer says it is: nothing here is proved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundShow {
    pub tag: ShowTag,
    /// The show's name, with a number behind it when another entry would read the same.
    pub name: String,
    pub computer: String,
    /// Where it is reached ([`super::CollabAddress`]).
    pub address: String,
    /// It claims to be a computer this one has joined before. Nobody has checked that.
    pub known: bool,
    /// It speaks another version of the protocol: joining it will be refused.
    pub other_version: bool,
}

/// How the search goes, for when nothing is found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindState {
    /// It has only begun, or shows were found.
    #[default]
    Looking,
    /// No answer for some seconds: there is no show, or something keeps the answers out.
    NothingFound,
    /// This computer is on no network.
    NoNetwork,
    /// This computer cannot search.
    Unavailable,
}
