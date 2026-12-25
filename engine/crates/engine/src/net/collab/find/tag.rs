// SPDX-License-Identifier: GPL-3.0-or-later

//! What a shared show is announced as. It is made of the show's id and its computer's key, so
//! that the same show has the same tag each time, and a computer whose key is known is known
//! from its tag, never from the name it gives. Whoever copies a tag gains nothing: the link
//! checks the key itself.

use openlab_core::{CollabKey, ShowTag, WorkspaceId};
use ring::digest;

pub fn tag_of(key: &CollabKey, show: WorkspaceId) -> ShowTag {
    let hash = hashed(&[b"openlab shared show", show.0.as_bytes()]);
    let [a, b, c, d, e, f, g, h, ..] = hash;
    with_salt(key, u64::from_be_bytes([a, b, c, d, e, f, g, h]))
}

/// Whether `tag` claims to be a show of the computer with this key.
pub fn is_of(tag: &ShowTag, key: &CollabKey) -> bool {
    let salt = tag.as_str().get(..16);
    salt.and_then(|salt| u64::from_str_radix(salt, 16).ok())
        .is_some_and(|salt| with_salt(key, salt) == *tag)
}

fn with_salt(key: &CollabKey, salt: u64) -> ShowTag {
    let salt = salt.to_be_bytes();
    let claim = hashed(&[b"openlab show computer", key.as_str().as_bytes(), &salt]);
    let mut bytes = [0; ShowTag::BYTES];
    for (to, from) in bytes.iter_mut().zip(salt.iter().chain(&claim)) {
        *to = *from;
    }
    ShowTag::from_bytes(bytes)
}

/// Every part has one length for each first part, so no two lists read the same.
fn hashed(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = digest::Context::new(&digest::SHA256);
    for part in parts {
        hash.update(part);
    }
    // SHA-256's digest is 32 bytes.
    hash.finish().as_ref().try_into().unwrap_or([0; 32])
}
