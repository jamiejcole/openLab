// SPDX-License-Identifier: GPL-3.0-or-later

//! The encrypted link: TLS 1.3 with a bare public key on each side (RFC 7250), and the joining
//! computer's half of the hello.
//!
//! No certificate authority is involved. TLS proves that the other side holds the private half of
//! the key it shows; whose key that is, is known from a code (a first join) or because it was
//! pinned then (every later one).

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use openlab_core::{CollabCode, CollabKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{
    CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, ServerConfig,
    SignatureScheme,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

use super::keys::{CodeKey, Identity, PeerKey, Session, Side, stretch};
use super::wire::{Bye, Frames, FromGuest, FromHost, Hello, Refusal, WireError};
use super::wires::Wires;
use crate::net::gated::Gated;

/// Names this link in the TLS handshake, so nothing else that speaks TLS connects by mistake and
/// a later link that is not compatible is told apart at once.
const ALPN: &[u8] = b"openlab-collab/1";
/// Bytes a side takes from one it has not accepted: the TLS handshake (about 1 KiB with bare
/// keys) and the hello.
const PRE_AUTH_BYTES: usize = 16 * 1024;
/// What the system may hold of what the joining side sends.
const SEND_BUFFER: usize = 64 * 1024;
/// RFC 9266, `tls-exporter`.
const CHANNEL_BINDING: &[u8] = b"EXPORTER-Channel-Binding";
/// The salt a join code is stretched with. RFC 5705 leaves labels that begin so to private use.
const CODE_SALT: &[u8] = b"EXPERIMENTAL openLab join code salt";

/// Accepts an Ed25519 bare key: the pinned one, or any. "Any" says nothing about who it is; the
/// caller must then have the code proved, or look the key up.
#[derive(Debug)]
struct RawKeys {
    pinned: Option<CollabKey>,
    provider: Arc<CryptoProvider>,
}

impl RawKeys {
    fn check(&self, shown: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        let key = PeerKey::from_spki(shown).ok_or(CertificateError::BadEncoding)?;
        if self
            .pinned
            .as_ref()
            .is_some_and(|pinned| *pinned != key.name())
        {
            return Err(CertificateError::ApplicationVerificationFailure.into());
        }
        Ok(())
    }

    fn signature(
        &self,
        message: &[u8],
        shown: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(shown.as_ref()),
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    /// TLS 1.2 is neither built nor offered.
    fn no_tls12() -> rustls::Error {
        rustls::Error::General("TLS 1.2 is not used".into())
    }
}

impl ServerCertVerifier for RawKeys {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.check(end_entity)
            .map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(Self::no_tls12())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for RawKeys {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        self.check(end_entity)
            .map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(Self::no_tls12())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

fn verifier(pinned: Option<CollabKey>) -> Arc<RawKeys> {
    // rustls marks its ring provider deprecated for having no post-quantum key exchange: traffic
    // recorded today could be read by a quantum computer some day. What a show sends is worth
    // nothing by then, and nobody can join a show afterwards.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Arc::new(RawKeys { pinned, provider })
}

fn certified(identity: &Identity) -> Result<Arc<CertifiedKey>, rustls::Error> {
    let key = rustls::crypto::ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(
        identity.pkcs8().to_vec(),
    ))?;
    let spki = CertificateDer::from(identity.public().to_spki());
    Ok(Arc::new(CertifiedKey::new(vec![spki], key)))
}

/// The show computer's side of TLS. A key is asked of everyone; none is refused here.
pub(super) fn host_tls(identity: &Identity) -> Result<TlsAcceptor, rustls::Error> {
    let keys = verifier(None);
    let mut config = ServerConfig::builder_with_provider(keys.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(keys)
        .with_cert_resolver(Arc::new(
            rustls::server::AlwaysResolvesServerRawPublicKeys::new(certified(identity)?),
        ));
    config.alpn_protocols = vec![ALPN.to_vec()];
    // No resumption: every link proves both keys anew.
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    Ok(TlsAcceptor::from(Arc::new(config)))
}

fn joining_tls(
    identity: &Identity,
    pinned: Option<CollabKey>,
) -> Result<TlsConnector, rustls::Error> {
    let keys = verifier(pinned);
    let mut config = ClientConfig::builder_with_provider(keys.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(keys)
        .with_client_cert_resolver(Arc::new(
            rustls::client::AlwaysResolvesClientRawPublicKeys::new(certified(identity)?),
        ));
    config.alpn_protocols = vec![ALPN.to_vec()];
    config.resumption = rustls::client::Resumption::disabled();
    config.enable_sni = false;
    Ok(TlsConnector::from(Arc::new(config)))
}

/// A caller that shows no key.
#[cfg(test)]
pub(super) fn keyless_tls_for_test() -> TlsConnector {
    let keys = verifier(None);
    let mut config = ClientConfig::builder_with_provider(keys.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(keys)
        .with_no_client_auth();
    config.alpn_protocols = vec![ALPN.to_vec()];
    TlsConnector::from(Arc::new(config))
}

/// Why a link stopped working.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("the connection was lost: {0}")]
    Io(#[from] io::Error),
    #[error("the connection was closed")]
    Closed,
    #[error("the other side sent {0}")]
    Wire(#[from] WireError),
    #[error("the encrypted session could not be used")]
    Tls,
    #[error("the other side stopped reading")]
    Stalled,
}

/// One encrypted connection, in frames.
pub struct Link {
    stream: TlsStream<Gated>,
    frames: Frames,
    /// Lifts the limit on what the other side may send ([`PRE_AUTH_BYTES`]).
    accepted: Arc<AtomicBool>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link").finish_non_exhaustive()
    }
}

impl Link {
    fn new(stream: TlsStream<Gated>, accepted: Arc<AtomicBool>) -> Self {
        Self {
            stream,
            frames: Frames::default(),
            accepted,
        }
    }

    /// The show computer's side of the TLS handshake. The caller bounds the time it may take.
    pub(super) async fn accept(tls: &TlsAcceptor, tcp: TcpStream) -> Result<Self, LinkError> {
        // Small frames, each worth sending at once.
        let _ = tcp.set_nodelay(true);
        let (gated, accepted) = Gated::new(tcp, PRE_AUTH_BYTES);
        Ok(Self::new(tls.accept(gated).await?.into(), accepted))
    }

    async fn open(tls: &TlsConnector, tcp: TcpStream) -> Result<Self, LinkError> {
        let _ = tcp.set_nodelay(true);
        let (gated, accepted) = Gated::new(tcp, PRE_AUTH_BYTES);
        // TLS asks for a name; it is neither sent nor checked, the key is.
        let nobody = ServerName::IpAddress(std::net::Ipv4Addr::UNSPECIFIED.into());
        let stream = tls.connect(nobody, gated).await?;
        Ok(Self::new(stream.into(), accepted))
    }

    /// The joining side's TLS without its hello, for a test that says something else instead.
    #[cfg(test)]
    pub(super) async fn open_for_test(identity: &Identity, tcp: TcpStream) -> Self {
        let tls = joining_tls(identity, None).unwrap();
        Self::open(&tls, tcp).await.unwrap()
    }

    /// The other side has shown who it is.
    pub(super) fn trust(&self) {
        self.accepted.store(true, Ordering::Release);
    }

    /// The key the other side proved it holds.
    pub(super) fn peer(&self) -> Result<PeerKey, LinkError> {
        let (_, tls) = self.stream.get_ref();
        tls.peer_certificates()
            .and_then(|shown| shown.first())
            .and_then(|key| PeerKey::from_spki(key))
            .ok_or(LinkError::Tls)
    }

    /// What proofs of this TLS session are tied to.
    pub(super) fn session(&self, joining: PeerKey, host: PeerKey) -> Result<Session, LinkError> {
        let export = |label| {
            match &self.stream {
                TlsStream::Client(s) => s.get_ref().1.export_keying_material([0; 32], label, None),
                TlsStream::Server(s) => s.get_ref().1.export_keying_material([0; 32], label, None),
            }
            .map_err(|_| LinkError::Tls)
        };
        Ok(Session {
            salt: export(CODE_SALT)?,
            exporter: export(CHANNEL_BINDING)?,
            joining,
            host,
        })
    }

    /// Sends one encoded frame. Dropped half way, it leaves the link unusable.
    pub(super) async fn send(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        self.stream.write_all(frame).await?;
        self.stream.flush().await?;
        Ok(())
    }

    /// The next frame's body. Losing the race in a `select!` loses no bytes.
    pub(super) async fn body(&mut self) -> Result<Vec<u8>, LinkError> {
        let mut chunk = [0u8; 2048];
        loop {
            if let Some(body) = self.frames.next_body()? {
                return Ok(body);
            }
            let n = self.stream.read(&mut chunk).await?;
            if n == 0 {
                return Err(LinkError::Closed);
            }
            self.frames.push(chunk.get(..n).unwrap_or_default());
        }
    }

    /// The link for both directions at once, once each side has accepted the other.
    pub(super) fn into_wires(self, stall: Duration) -> Wires {
        Wires::new(self.stream, self.frames, stall)
    }

    /// Ends the link so that what was sent still arrives.
    pub(super) async fn close(mut self) {
        let _ = self.stream.shutdown().await;
    }
}

/// What the joining computer has to show.
#[derive(Clone, Debug)]
pub enum Credential {
    /// The code on the show computer's screen: a first join.
    Code(CollabCode),
    /// The show computer's key, kept from the first join ([`HostInfo::key`]).
    Known(CollabKey),
}

/// The show computer, as an accepted link found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostInfo {
    /// Proved: pin it.
    pub key: CollabKey,
    pub name: String,
    pub version: String,
}

/// An accepted link.
#[derive(Debug)]
pub struct Joined {
    pub link: Link,
    pub host: HostInfo,
}

/// Why a join failed. No message holds the code or anything made from it.
#[derive(Debug, thiserror::Error)]
pub enum JoinError {
    #[error("no answer from that address: {0}")]
    Unreachable(io::Error),
    #[error("the show computer did not answer in time")]
    TimedOut,
    /// The key is not the pinned one: another computer has the address, somebody is in the
    /// middle, or the show computer's key file was replaced.
    #[error("the computer at that address is not the one known before")]
    NotTheKnownComputer,
    /// It accepted the code without knowing it: an impostor.
    #[error("the computer at that address does not know the code")]
    HostUnproven,
    #[error("the show computer refused: {why:?} (it runs openLab {version}, protocol {protocol})")]
    Refused {
        why: Refusal,
        protocol: u32,
        version: String,
    },
    #[error(transparent)]
    Link(#[from] LinkError),
}

/// Joins the show computer at `address` (a name or an IP address). `me.proof` is ignored.
/// `limit` bounds what comes before a code's stretching and again what comes after; the stretching
/// takes a moment of its own.
pub async fn connect(
    address: &str,
    port: u16,
    identity: &Identity,
    credential: &Credential,
    me: &Hello,
    limit: Duration,
) -> Result<Joined, JoinError> {
    let pinned = match credential {
        Credential::Known(key) => Some(key.clone()),
        Credential::Code(_) => None,
    };
    let tls = joining_tls(identity, pinned).map_err(|_| LinkError::Tls)?;
    let opening = async {
        let tcp = TcpStream::connect((address, port))
            .await
            .map_err(JoinError::Unreachable)?;
        // What the system holds, a stop cannot overtake.
        let _ = socket2::SockRef::from(&tcp).set_send_buffer_size(SEND_BUFFER);
        Link::open(&tls, tcp).await.map_err(tls_failure)
    };
    let link = timeout(limit, opening)
        .await
        .unwrap_or(Err(JoinError::TimedOut))?;
    let key = link.peer()?;
    let session = link.session(identity.public(), key)?;
    let code = match credential {
        Credential::Known(_) => None,
        Credential::Code(code) => {
            let code = code.clone();
            let stretched = tokio::task::spawn_blocking(move || stretch(&code, &session)).await;
            Some(stretched.map_err(|_| LinkError::Tls)?)
        }
    };
    timeout(limit, introduce(link, key, session, code.as_ref(), me))
        .await
        .unwrap_or(Err(JoinError::TimedOut))
}

/// Tells a key that is not the pinned one from any other failure of the handshake.
fn tls_failure(error: LinkError) -> JoinError {
    if let LinkError::Io(e) = &error
        && let Some(rustls::Error::InvalidCertificate(_)) =
            e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>())
    {
        return JoinError::NotTheKnownComputer;
    }
    error.into()
}

async fn introduce(
    mut link: Link,
    key: PeerKey,
    session: Session,
    code: Option<&CodeKey>,
    me: &Hello,
) -> Result<Joined, JoinError> {
    let hello = Hello {
        proof: code.map(|code| code.prove(Side::Joining, &session)),
        ..me.clone()
    };
    link.send(&FromGuest::Hello(hello).encode()).await?;
    let answer = FromHost::decode(&link.body().await?).map_err(LinkError::Wire)?;
    let host = match answer {
        FromHost::Welcome(host) => host,
        FromHost::Refused {
            why,
            protocol,
            version,
        } => {
            return Err(JoinError::Refused {
                why,
                protocol,
                version,
            });
        }
        FromHost::Ping { .. }
        | FromHost::Bye(_)
        | FromHost::Rights(_)
        | FromHost::Asked
        | FromHost::Part { .. } => {
            return Err(LinkError::Wire(WireError::Message).into());
        }
    };
    // Before anything it says is believed: whoever has the address could have said "welcome".
    if let Some(code) = code
        && !host
            .proof
            .is_some_and(|proof| code.check(Side::Host, &session, &proof))
    {
        return Err(JoinError::HostUnproven);
    }
    if host.protocol != me.protocol {
        return Err(JoinError::Refused {
            why: Refusal::Version,
            protocol: host.protocol,
            version: host.version,
        });
    }
    link.trust();
    Ok(Joined {
        link,
        host: HostInfo {
            key: key.name(),
            name: host.name,
            version: host.version,
        },
    })
}

/// How an accepted link ended, seen from the joining computer.
#[derive(Debug)]
pub enum Ended {
    /// The show computer ended it and said why: do not retry ([`Bye::Off`]: later, perhaps).
    Bye(Bye),
    /// The network or the show computer went away: retry with [`Credential::Known`].
    Lost(LinkError),
    /// Nothing was heard for as long as was allowed: as `Lost`.
    Silent,
}

/// A joined computer that asks for no show, for tests of the link alone.
#[cfg(any(test, feature = "test-support"))]
impl Joined {
    /// Answers the show computer's pings until the link ends. `silence`: how long may pass
    /// without one.
    pub async fn follow(&mut self, silence: Duration) -> Ended {
        loop {
            let body = match timeout(silence, self.link.body()).await {
                Err(_) => return Ended::Silent,
                Ok(Err(e)) => return Ended::Lost(e),
                Ok(Ok(body)) => body,
            };
            let pong = match FromHost::decode(&body) {
                Ok(FromHost::Ping { seq, .. }) => FromGuest::Pong { seq }.encode(),
                Ok(FromHost::Bye(why)) => return Ended::Bye(why),
                Ok(_) => return Ended::Lost(WireError::Message.into()),
                Err(e) => return Ended::Lost(e.into()),
            };
            match timeout(silence, self.link.send(&pong)).await {
                Err(_) => return Ended::Silent,
                Ok(Err(e)) => return Ended::Lost(e),
                Ok(Ok(())) => {}
            }
        }
    }

    /// Says a frame whatever the show computer makes of it.
    pub async fn say(&mut self, frame: &FromGuest) -> Result<(), LinkError> {
        self.link.send(&frame.encode()).await
    }

    /// The next frame.
    pub async fn hear(&mut self) -> Result<FromHost, LinkError> {
        self.link.frames.accept_parts();
        Ok(FromHost::decode(&self.link.body().await?)?)
    }

    /// Leaves: the show computer is told, so it does not wait for a computer that is gone.
    pub async fn leave(mut self) {
        let say = async {
            if self.link.send(&FromGuest::Bye.encode()).await.is_ok() {
                self.link.close().await;
            }
        };
        let _ = timeout(Duration::from_secs(1), say).await;
    }
}
