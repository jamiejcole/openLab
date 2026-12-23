// SPDX-License-Identifier: GPL-3.0-or-later

//! Who a computer is and how a code proves a first join: the key pair kept on disk, the one-time
//! code, and the proofs made from it.
//!
//! Nothing here is new cryptography. Keys are Ed25519 (RFC 8032) in PKCS#8. A code is stretched
//! with PBKDF2-HMAC-SHA-256 (RFC 8018); a proof is HMAC-SHA-256 under that key over the TLS
//! session's `tls-exporter` channel binding (RFC 9266) and both public keys. That is what SCRAM
//! (RFC 7677) does with a password and a channel binding.

use std::fmt;
use std::io;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Mutex;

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

/// A computer's public key: what the other side pins. Not a secret.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PeerKey([u8; 32]);

impl PeerKey {
    /// From the raw public key TLS carries; `None` for anything but Ed25519.
    pub(super) fn from_spki(spki: &[u8]) -> Option<Self> {
        let key = spki.strip_prefix(&SPKI_PREFIX)?;
        Some(Self(key.try_into().ok()?))
    }

    pub(super) fn to_spki(self) -> Vec<u8> {
        [SPKI_PREFIX.as_slice(), &self.0].concat()
    }

    /// Reads the form [`fmt::Display`] writes (64 hex digits), as settings keep it.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut key = [0u8; 32];
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(Self(key))
    }
}

impl fmt::Display for PeerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for PeerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PeerKey({self})")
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
            .field("public", &self.public)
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

    pub fn public(&self) -> PeerKey {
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

/// Characters of a code: no I, L, O or U, which are misread or mistyped (Crockford's base 32).
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 10 characters of 5 bits: 50 bits.
const CODE_CHARS: usize = 10;
/// PBKDF2 rounds. The joining side proves first, so an impostor posing as the show computer gets
/// one proof to test guesses against on its own machines, for as long as the code lives. Without
/// these rounds a few hundred graphics cards search 2^50 codes in that time; with them they need
/// years. One derivation is a few tenths of a second on an old Mac, so never on a shared thread.
const ROUNDS: NonZeroU32 = NonZeroU32::MIN.saturating_add(599_999); // 600 000
/// Separates these keys from any other use of PBKDF2. It need not be random: a code is.
const SALT: &[u8] = b"openLab collaboration join code 1";

/// A one-time code, as the show computer shows it and the other types it.
#[derive(Clone, PartialEq, Eq)]
pub struct JoinCode([u8; CODE_CHARS]);

impl fmt::Debug for JoinCode {
    // A secret: never printed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JoinCode(..)")
    }
}

impl JoinCode {
    pub(super) fn generate() -> Result<Self, IdentityError> {
        let mut bytes = [0u8; CODE_CHARS];
        getrandom::fill(&mut bytes).map_err(|_| IdentityError::Entropy)?;
        // 32 characters divide 256, so every one is equally likely.
        Ok(Self(bytes.map(|b| symbol(b & 31))))
    }

    /// What was typed: any case, with or without the dash and spaces, and the letters left out of
    /// the alphabet read as the digits they look like. `None`: this cannot be a code.
    pub fn parse(typed: &str) -> Option<Self> {
        let mut code = [0u8; CODE_CHARS];
        let mut n = 0;
        for c in typed.chars() {
            let c = match c.to_ascii_uppercase() {
                '-' | ' ' => continue,
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let c = u8::try_from(c).ok().filter(|b| ALPHABET.contains(b))?;
            *code.get_mut(n)? = c;
            n += 1;
        }
        (n == CODE_CHARS).then_some(Self(code))
    }

    /// The code to show a person: two groups of five. Only for the screen, never for a log.
    pub fn shown(&self) -> String {
        let text: String = self.0.iter().copied().map(char::from).collect();
        let (a, b) = text.split_at(CODE_CHARS / 2);
        format!("{a}-{b}")
    }

    /// The key both sides prove they hold. Slow on purpose (see [`ROUNDS`]).
    pub(super) fn stretch(&self) -> CodeKey {
        let mut key = [0u8; 32];
        ring::pbkdf2::derive(
            ring::pbkdf2::PBKDF2_HMAC_SHA256,
            ROUNDS,
            SALT,
            &self.0,
            &mut key,
        );
        CodeKey(hmac::Key::new(hmac::HMAC_SHA256, &key))
    }
}

fn symbol(five_bits: u8) -> u8 {
    ALPHABET
        .get(usize::from(five_bits))
        .copied()
        .unwrap_or(b'0')
}

/// A stretched code.
#[derive(Clone)]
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

    #[test]
    fn a_code_is_read_however_it_is_typed_and_never_printed() {
        let code = JoinCode::generate().unwrap();
        let shown = code.shown();
        assert_eq!(shown.len(), 11);
        assert_eq!(JoinCode::parse(&shown), Some(code.clone()));
        let loose = format!(" {} ", shown.to_lowercase().replace('-', " "));
        assert_eq!(JoinCode::parse(&loose), Some(code.clone()));
        assert_eq!(
            JoinCode::parse("oil00-00000"),
            JoinCode::parse("01100-00000")
        );
        assert_ne!(JoinCode::generate().unwrap(), code);
        for bad in [
            "",
            "ABCDE",
            "ABCDE-FGHJKM",
            "ABCDE-FGHJU",
            "ABCDE-FGHJ\u{e9}",
        ] {
            assert_eq!(JoinCode::parse(bad), None, "{bad:?}");
        }
        assert_eq!(format!("{code:?}"), "JoinCode(..)");
    }

    /// A proof holds only for its side, its session, both its keys and its code.
    #[test]
    fn a_proof_is_worth_nothing_anywhere_else() {
        let (a, b) = (
            Identity::generate().unwrap().public(),
            Identity::generate().unwrap().public(),
        );
        let session = Session {
            exporter: [7; 32],
            joining: a,
            host: b,
        };
        let key = JoinCode::generate().unwrap().stretch();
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
        let wrong = JoinCode::generate().unwrap().stretch();
        assert!(!wrong.check(Side::Joining, &session, &proof));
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
        let text = made.public().to_string();
        assert_eq!(PeerKey::parse(&text), Some(made.public()));
        assert_eq!(PeerKey::parse(&text[1..]), None);
        assert_eq!(
            format!("{made:?}"),
            format!("Identity {{ public: PeerKey({text}), .. }}")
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
