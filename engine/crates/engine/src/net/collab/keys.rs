// SPDX-License-Identifier: GPL-3.0-or-later

//! Who a computer is and how a code proves a first join: the key pair kept on disk, the one-time
//! code, and the proofs made from it.
//!
//! Nothing here is new cryptography. Keys are Ed25519 (RFC 8032) in PKCS#8. A code is stretched
//! with PBKDF2-HMAC-SHA-256 (RFC 8018), salted with a value exported from the TLS session (RFC 8446,
//! 7.5); a proof is HMAC-SHA-256 under that key over the session's `tls-exporter` channel binding
//! (RFC 9266) and both public keys. That is what SCRAM (RFC 7677) does with a password, a salt and
//! a channel binding.

use std::fmt;
use std::io;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Mutex;

use openlab_core::{CollabCode, CollabKey};
use ring::digest;
use ring::hmac;
use ring::signature::{Ed25519KeyPair, KeyPair as _};

use crate::lock;
use crate::persist::{PersistError, read_bytes, unique_sibling, write_engine_file};

/// An Ed25519 public key as a `SubjectPublicKeyInfo` (RFC 8410) is this, then the 32 key bytes.
const SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];
/// A key file is 83 bytes; anything near this is not one.
const MAX_KEY_FILE_BYTES: usize = 1024;

/// A computer's public key, as TLS shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PeerKey([u8; 32]);

impl PeerKey {
    /// From the raw public key TLS carries; `None` for anything but Ed25519.
    pub(super) fn from_spki(spki: &[u8]) -> Option<Self> {
        let key = spki.strip_prefix(&SPKI_PREFIX)?;
        Some(Self(key.try_into().ok()?))
    }

    pub(super) fn to_spki(self) -> Vec<u8> {
        [SPKI_PREFIX.as_slice(), &self.0].concat()
    }

    /// What the computer is known by, and what the other side pins: the SHA-256 of the whole
    /// `SubjectPublicKeyInfo`, as key pins usually are (RFC 7469).
    pub(super) fn name(self) -> CollabKey {
        let hash = digest::digest(&digest::SHA256, &self.to_spki());
        // SHA-256's digest is 32 bytes.
        CollabKey::from_hash(hash.as_ref().try_into().unwrap_or([0; 32]))
    }
}

/// This computer's key pair.
pub struct Identity {
    pkcs8: Vec<u8>,
    public: PeerKey,
}

impl fmt::Debug for Identity {
    // The private key is a secret: never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("key", &self.key())
            .finish_non_exhaustive()
    }
}

/// Why this computer has no usable key. Says nothing of the file's content.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("no randomness for this computer's key")]
    Entropy,
    #[error("this computer's key cannot be read or kept: {0}")]
    File(#[from] PersistError),
    #[error("this computer's key is damaged and could not be set aside: {0}")]
    SetAside(io::Error),
}

/// What [`Identity::load_or_make`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFile {
    Loaded,
    /// There was none: first use, or somebody removed it.
    Made,
    /// It was damaged: set aside, and a new key made. Computers that knew the old key refuse
    /// this one until they join again with a code.
    Replaced,
}

impl Identity {
    /// The key pair in `path`, made on first use. Reads and writes the disk.
    ///
    /// A damaged file is kept beside it as `.corrupt` and replaced. One that cannot be *read*
    /// (permissions, a failing disk) is an error and stays: the key may still be good, and a new
    /// one would shut out every computer that knows it.
    pub fn load_or_make(path: &Path) -> Result<(Self, KeyFile), IdentityError> {
        // The listener and a joining link may both be the first to need it.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _one = lock(&ONE_AT_A_TIME);
        let found = match read_bytes(path, MAX_KEY_FILE_BYTES) {
            Ok(bytes) => match Self::from_pkcs8(bytes) {
                Some(identity) => {
                    keep_private(path)?;
                    return Ok((identity, KeyFile::Loaded));
                }
                None => KeyFile::Replaced,
            },
            Err(PersistError::TooLarge { .. }) => KeyFile::Replaced,
            Err(PersistError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                KeyFile::Made
            }
            Err(e) => return Err(e.into()),
        };
        if found == KeyFile::Replaced {
            // Only cut short, it may still hold most of the key: it stays the owner's alone.
            keep_private(path)?;
            std::fs::rename(path, unique_sibling(path, "corrupt"))
                .map_err(IdentityError::SetAside)?;
        }
        let identity = Self::generate()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(PersistError::io("create", dir))?;
        }
        write_engine_file(path, &identity.pkcs8, |_| {})?;
        Ok((identity, found))
    }

    pub(super) fn generate() -> Result<Self, IdentityError> {
        Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .ok()
            .and_then(|der| Self::from_pkcs8(der.as_ref().to_vec()))
            .ok_or(IdentityError::Entropy)
    }

    /// `None` if the bytes are not a key pair, or its halves do not belong together (which finds
    /// a flipped bit in either).
    pub fn from_pkcs8(pkcs8: Vec<u8>) -> Option<Self> {
        let pair = Ed25519KeyPair::from_pkcs8(&pkcs8).ok()?;
        let public = PeerKey(pair.public_key().as_ref().try_into().ok()?);
        Some(Self { pkcs8, public })
    }

    /// What other computers know this one by.
    pub fn key(&self) -> CollabKey {
        self.public.name()
    }

    pub(super) fn public(&self) -> PeerKey {
        self.public
    }

    pub(super) fn pkcs8(&self) -> &[u8] {
        &self.pkcs8
    }
}

/// Takes the file away from everyone but its owner, should a copy or a restore have opened it up.
/// On Windows the folder, inside the user's profile, already does.
fn keep_private(path: &Path) -> Result<(), PersistError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(path)
            .map_err(PersistError::io("inspect", path))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(PersistError::io("protect", path))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// PBKDF2 rounds. The joining side proves first, so an impostor posing as the show computer gets
/// one proof to test guesses against on its own machines, for as long as the code lives. The salt is
/// the session's own, so nothing made beforehand helps: it is one derivation for each guess, up to
/// 10^8 for the eight digits. One graphics card does about a tenth of that in the code's 10 minutes,
/// so several still find it. What guards then is that the show computer asks its operator first, or
/// lets a new computer watch only. One derivation is a few tenths of a second on an old Mac, so never
/// on a shared thread.
#[cfg(not(openlab_sanitizer))]
const ROUNDS: NonZeroU32 = NonZeroU32::MIN.saturating_add(599_999); // 600 000
/// A sanitizer build alone (the Makefile's two targets): instrumented, a derivation takes seconds,
/// and a join, which has one at each end, would not fit the connection's time limits.
#[cfg(openlab_sanitizer)]
const ROUNDS: NonZeroU32 = NonZeroU32::MIN.saturating_add(999); // 1 000

/// A new code, each as likely as any other, from the operating system's generator.
pub(super) fn new_code() -> Result<CollabCode, IdentityError> {
    // One number in 10^11 is no code; four in a row mean that the generator is broken.
    for _ in 0..4 {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|_| IdentityError::Entropy)?;
        if let Some(code) = CollabCode::from_random(u64::from_le_bytes(bytes)) {
            return Ok(code);
        }
    }
    Err(IdentityError::Entropy)
}

/// The key both sides prove they hold in this session, and in no other. Slow on purpose (see
/// [`ROUNDS`]).
pub(super) fn stretch(code: &CollabCode, session: &Session) -> CodeKey {
    let mut key = [0u8; 32];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        ROUNDS,
        &session.salt,
        code.as_str().as_bytes(),
        &mut key,
    );
    CodeKey(hmac::Key::new(hmac::HMAC_SHA256, &key))
}

/// A stretched code.
pub(super) struct CodeKey(hmac::Key);

/// Whose proof: each side's differs, so one cannot be sent back as the other.
#[derive(Clone, Copy, Debug)]
pub(super) enum Side {
    Joining,
    Host,
}

/// The TLS session a proof is tied to, as one side sees it. An impostor in the middle has two
/// sessions, with its own key in each, so a proof made in one is worthless in the other. The
/// keys are named beside the exporter because TLS 1.3's does not cover the joining side's.
#[derive(Clone, Copy)]
pub(super) struct Session {
    /// What the code is stretched with: fresh for each session, known to both ends, and neither
    /// end's to choose.
    pub salt: [u8; 32],
    pub exporter: [u8; 32],
    pub joining: PeerKey,
    pub host: PeerKey,
}

/// Evidence of knowing the code, in one session.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Proof(pub(super) [u8; 32]);

impl fmt::Debug for Proof {
    // Guesses at a code can be tested against it: never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Proof(..)")
    }
}

impl CodeKey {
    /// Every part has a fixed length, so two different inputs never read the same.
    fn message(side: Side, session: &Session) -> Vec<u8> {
        let label: &[u8; 24] = match side {
            Side::Joining => b"openLab join 1: joining ",
            Side::Host => b"openLab join 1: host    ",
        };
        [
            label.as_slice(),
            &session.exporter,
            &session.joining.0,
            &session.host.0,
        ]
        .concat()
    }

    pub(super) fn prove(&self, side: Side, session: &Session) -> Proof {
        let tag = hmac::sign(&self.0, &Self::message(side, session));
        // SHA-256's tag is 32 bytes.
        Proof(tag.as_ref().try_into().unwrap_or([0; 32]))
    }

    /// In constant time.
    pub(super) fn check(&self, side: Side, session: &Session, proof: &Proof) -> bool {
        hmac::verify(&self.0, &Self::message(side, session), &proof.0).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(openlab_sanitizer))]
    #[test]
    fn a_code_is_stretched_with_all_its_rounds() {
        assert_eq!(ROUNDS.get(), 600_000);
    }

    /// A proof holds only for its side, its session, both its keys and its code.
    #[test]
    fn a_proof_is_worth_nothing_anywhere_else() {
        let (a, b) = (
            Identity::generate().unwrap().public(),
            Identity::generate().unwrap().public(),
        );
        let session = Session {
            salt: [6; 32],
            exporter: [7; 32],
            joining: a,
            host: b,
        };
        let code = new_code().unwrap();
        let key = stretch(&code, &session);
        let proof = key.prove(Side::Joining, &session);
        assert!(key.check(Side::Joining, &session, &proof));
        assert!(!key.check(Side::Host, &session, &proof), "reflected");
        for other in [
            Session {
                exporter: [8; 32],
                ..session
            },
            Session {
                joining: b,
                ..session
            },
            Session { host: a, ..session },
        ] {
            assert!(!key.check(Side::Joining, &other, &proof));
        }
        let salt = [8; 32];
        for wrong in [
            stretch(&new_code().unwrap(), &session),
            // The right code's key, made before the session.
            stretch(&code, &Session { salt, ..session }),
        ] {
            assert!(!wrong.check(Side::Joining, &session, &proof));
        }
        assert_eq!(format!("{proof:?}"), "Proof(..)");
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_key_is_made_once_and_kept_for_its_owner_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new").join("collab.key");
        let (made, how) = Identity::load_or_make(&path).unwrap();
        assert_eq!(how, KeyFile::Made);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(mode(&path), 0o600);
            // A restore from a backup opened it up: closed again on the next use.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let (loaded, how) = Identity::load_or_make(&path).unwrap();
        assert_eq!((loaded.public(), how), (made.public(), KeyFile::Loaded));
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600);
        assert_eq!(
            format!("{made:?}"),
            format!("Identity {{ key: {:?}, .. }}", made.key())
        );
    }

    /// Cut short, one bit flipped in either half, empty, or far too long.
    #[test]
    fn a_damaged_key_is_set_aside_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("collab.key");
        let good = Identity::generate().unwrap();
        let flipped = |at: usize| {
            let mut bytes = good.pkcs8().to_vec();
            bytes[at] ^= 1;
            bytes
        };
        let last = good.pkcs8().len() - 1;
        for damaged in [
            good.pkcs8()[..40].to_vec(),
            flipped(20),
            flipped(last),
            Vec::new(),
            vec![0; MAX_KEY_FILE_BYTES + 1],
        ] {
            std::fs::write(&path, &damaged).unwrap();
            let aside = unique_sibling(&path, "corrupt");
            let (new, how) = Identity::load_or_make(&path).unwrap();
            assert_eq!(how, KeyFile::Replaced);
            assert_ne!(new.public(), good.public());
            assert_eq!(std::fs::read(&aside).unwrap(), damaged);
            #[cfg(unix)]
            assert_eq!((mode(&path), mode(&aside)), (0o600, 0o600));
            let (again, how) = Identity::load_or_make(&path).unwrap();
            assert_eq!((again.public(), how), (new.public(), KeyFile::Loaded));
        }
    }

    /// What cannot be read may be a good key: nothing is replaced.
    #[test]
    fn a_key_that_cannot_be_read_is_an_error_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("collab.key");
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            Identity::load_or_make(&path),
            Err(IdentityError::File(_))
        ));
        assert!(path.is_dir());
    }
}
